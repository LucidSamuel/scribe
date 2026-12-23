"""Clear integer reference for the fixed, two-token E02-R4 simulation.

The archive records maximum absolute inputs to each history's floor operations
but omits the candidate output vectors. Matching peaks is a weaker comparison
than matching every output. The optional JSON check covers the separate clear
reference vectors only.
"""

import argparse
import json
from pathlib import Path
from random import Random


def _dot_rows(weights: list[int], vector: list[int]) -> list[int]:
    width = len(vector)
    return [
        sum(weight * x for weight, x in zip(weights[i:i + width], vector, strict=True))
        for i in range(0, len(weights), width)
    ]


def clear_histories() -> tuple[list[int], list[dict]]:
    # The fixture draws a 32 x 8 projection and an 8 x 16 output matrix
    # per layer, both in row-major order. All histories share the weights.
    draw = Random(3721)
    layers = [
        ([draw.randrange(-12, 13) for _ in range(32 * 8)],
         [draw.randrange(-12, 13) for _ in range(8 * 16)])
        for _ in range(16)
    ]
    maxima, outputs = [], []
    for history in range(64):
        prompt = Random(9240 + history)
        memory = [[0] * 16 for _ in layers]
        peak = 0
        for _ in range(2):
            hidden = [prompt.randrange(-64, 65) for _ in range(8)]
            for layer, (projection, output) in enumerate(layers):
                projected = _dot_rows(projection, hidden)
                z = [v // 128 for v in projected]
                keys, queries, values = z[:4], z[4:8], z[8:16]
                old = memory[layer]

                # Two heads each have two ranks and four channels. Both
                # the update and the query use memory before this step.
                updates = [
                    240 * previous + keys[i // 4] * values[4 * (i // 8) + i % 4]
                    for i, previous in enumerate(old)
                ]
                reads = [
                    sum(queries[2 * (j // 4) + rank] * old[8 * (j // 4) + 4 * rank + j % 4]
                        for rank in range(2))
                    for j in range(8)
                ]
                products = [a * b for a, b in zip(z[16:24], z[24:], strict=True)]
                memory[layer] = [v // 256 for v in updates]
                branch = _dot_rows(output, [v // 256 for v in reads + products])
                hidden = [x + y // 128 for x, y in zip(hidden, branch, strict=True)]

                pre_floor = projected + updates + reads + products + branch
                peak = max(peak, max(map(abs, pre_floor)))
                # Plain signed arithmetic is sufficient on this fixture only
                # while each pre-floor register and residual fits in 128 bits.
                if max(peak, max(map(abs, hidden))) >= 1 << 127:
                    raise ValueError(f"history {history} exceeds the signed reference range")

        maxima.append(peak)
        outputs.append({
            "n": history,
            "h": [x % (1 << 128) for x in hidden],
            "state": [[x % (1 << 128) for x in row] for row in memory],
        })
    return maxima, outputs


def peaks() -> list[int]:
    """Return one absolute pre-floor maximum per history, in history order."""
    return clear_histories()[0]


def verify_reference(rows: object) -> list[int]:
    """Compare decoded reference data, including all 16,896 integer outputs."""
    maxima, expected = clear_histories()
    if not isinstance(rows, list) or len(rows) != len(expected):
        raise ValueError("expected 64 reference histories")
    for i, (actual, wanted) in enumerate(zip(rows, expected, strict=True)):
        # JSON spelling distinguishes booleans and floats from equal integers.
        if json.dumps(actual, sort_keys=True) != json.dumps(wanted, sort_keys=True):
            raise ValueError(f"reference mismatch in history {i}")
    return maxima


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", nargs="?", type=Path, help="optional reference JSON file")
    args = parser.parse_args()
    if args.reference:
        maxima = verify_reference(json.loads(args.reference.read_bytes()))
    else:
        maxima = peaks()
    print(json.dumps(maxima))
