# diff-clarify

Turn a Git diff and the usages of changed declarations into a self-contained HTML report.

![An order discount change in diff-clarify, with the change list on the left, the code diff in the center, and confirmed and possible usages on the right](assets/report-preview.png)

```sh
cargo install --git https://github.com/sunnyone/diff-clarify
diff-clarify main...feature -o review.html --json review.json
diff-clarify HEAD --open
```

- Use `A..B` or `A B` to compare two tips.
- Use `A...B` to compare the merge base with the tip of B.
- Use `A` to compare the tip of A with the working tree. Untracked files are excluded.

Without `-o`, the report is written to the current directory. The installed binary generates reports without a network connection.

On wide screens, the change list stays on the left, the diff is in the center, and impact is on the right. On narrow screens, use the links in the diff to jump to the impact section below it.

For Rust, Go, and Python, resolved references are labeled **Confirmed**. TypeScript, PHP, Java, and Kotlin results are labeled **Possible**. Possible usages may refer to other declarations. An empty result does not rule out impact.

HTML and JSON reports contain source code. Check that you can share the contents before distributing a report.

## Development

Building requires Rust 1.95 or later. Use Node.js and npm to rebuild the embedded CSS and JavaScript after editing the report UI.

```sh
(cd web && npm ci && npm run check && npm run build)
cargo test --locked
```

The browser tests use Playwright's Chromium Headless Shell. Set `DIFF_CLARIFY_CHROMIUM` if the executable is in a different location.

```sh
cargo build --locked
node tests/browser.mjs
```

To refresh the README preview, build the release binary and run the capture script with a local Chromium Headless Shell.

```sh
cargo build --release --locked
DIFF_CLARIFY_CHROMIUM=/path/to/chrome-headless-shell bash assets/capture-preview.sh
```
