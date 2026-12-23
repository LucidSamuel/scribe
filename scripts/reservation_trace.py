"""One logical resource per epoch. This fixture serializes all access."""
import hashlib
import sqlite3
import struct
from pathlib import Path


def output_id(resource, encoding, history, epoch, words):
    """Scribe reservation v2. Lengths count bytes, integers are big-endian."""
    if encoding not in ("u128_hex_be", "i128_hex_be"):
        raise ValueError("unsupported word encoding")
    name = resource.encode("utf-8")
    raw = (b"scribe-reservation-v2/accepted_output_sha256\0"
           + struct.pack(">Q", len(name)) + name + encoding.encode("ascii")
           + struct.pack(">QQQ", history, epoch, len(words)) + bytes.fromhex("".join(words)))
    return hashlib.sha256(raw).hexdigest()


class Receiver:
    """Capture committed receiver state and the separate, pre-decision observation."""

    def __init__(self, path: Path, resource: str, history: int, epoch: int):
        self.path = path.resolve()
        self.db = sqlite3.connect(self.path)
        # One file per receiver. Never silently recreate a lost database on restart.
        self.db.execute("CREATE TABLE slot (state TEXT, owner INTEGER)")
        self.db.execute("CREATE TABLE accepted (payload TEXT)")
        self.db.execute("INSERT INTO slot VALUES ('fresh', NULL)")
        self.db.commit()
        self.trace = dict(resource=resource, history=history, epoch=epoch, steps=[])

    def close(self):
        self.db.close()

    def slot(self):
        kind, owner = self.db.execute("SELECT state, owner FROM slot").fetchone()
        return dict(kind=kind) if owner is None else dict(kind=kind, owner=owner)

    def recover(self):
        self.db.execute("UPDATE slot SET state='retired', owner=NULL WHERE state='reserved'")

    def act(self, kind, **fields):
        before = self.slot()
        observed = []
        if kind == "restart":
            self.close()
            self.db = sqlite3.connect(self.path.as_uri() + "?mode=rw", uri=True)
        if kind == "deliver":
            observed.append(fields["payload"])
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if kind == "reserve":
                self.db.execute("UPDATE slot SET state='reserved', owner=? WHERE state='fresh'",
                                (fields["owner"],))
            elif kind == "deliver":
                changed = self.db.execute(
                    "UPDATE slot SET state='spent', owner=NULL WHERE state='reserved' AND owner=?",
                    (fields["owner"],))
                if changed.rowcount:
                    self.db.execute("INSERT INTO accepted VALUES (?)", (fields["payload"],))
            elif kind == "retire":
                self.db.execute("UPDATE slot SET state='retired', owner=NULL")
            elif kind == "restart":
                self.recover()
            else:
                raise ValueError(kind)
        events = self.trace["steps"]
        # Read the durable log after commit. Capture newly accepted labels only.
        offset = sum(len(e["accepted"]) for e in events)
        accepted = [p for p, in self.db.execute(
            "SELECT payload FROM accepted ORDER BY rowid LIMIT -1 OFFSET ?", (offset,))]
        events.append(dict(seq=len(events), action=dict(kind=kind, **fields), before=before,
                           after=self.slot(), observed=observed, accepted=accepted))
        return accepted


def publish(path, resource, encoding, history, epoch, words):
    """Only release the candidate if its delivery commits exactly once."""
    payload = output_id(resource, encoding, history, epoch, words)
    receiver = Receiver(path, resource, history, epoch)
    try:
        receiver.act("restart")
        receiver.act("reserve", owner=7)
        receiver.act("deliver", owner=8, payload=payload)
        delivered = receiver.act("deliver", owner=7, payload=payload)
        receiver.act("restart")
        receiver.act("deliver", owner=7, payload=payload)
        receiver.act("retire")
        receiver.act("restart")
        if delivered != [payload] or receiver.db.execute("SELECT payload FROM accepted").fetchall() != [(payload,)]:
            raise ValueError("unexpected delivery history")
        return receiver.trace
    finally:
        receiver.close()
