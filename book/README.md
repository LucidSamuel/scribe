# The Scribe Book

The source of the Scribe documentation, built with
[mdBook](https://rust-lang.github.io/mdBook/).

```sh
cargo install mdbook mdbook-katex mdbook-mermaid mdbook-admonish
mdbook serve book --open
```

Prose is wrapped at 80 columns. Chapters live under `src/`, and
`src/SUMMARY.md` is the table of contents.
