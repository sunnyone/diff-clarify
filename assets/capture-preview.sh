#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
bin=${DIFF_CLARIFY_BIN:-"$root/target/release/diff-clarify"}
scratch=$(mktemp -d)
trap 'rm -r "$scratch"' EXIT

cd "$scratch"
git init -q -b main
cat > orders.rs <<'RUST'
pub struct Order {
    pub subtotal_cents: u32,
}

impl Order {
    pub fn discount(&self) -> u32 {
        self.subtotal_cents / 10
    }
}

pub fn checkout(order: &Order) -> u32 {
    order.subtotal_cents - order.discount()
}

pub fn receipt_savings(order: &Order) -> u32 {
    order.discount()
}

macro_rules! sample_order {
    () => { Order { subtotal_cents: 6_000 } };
}

pub fn sample_savings() -> u32 {
    sample_order!().discount()
}
RUST
git add orders.rs
git -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm 'Add order pricing'
sed -i 's|        self.subtotal_cents / 10|        if self.subtotal_cents >= 5_000 {\n            self.subtotal_cents / 10\n        } else {\n            0\n        }|;s|    order.subtotal_cents - order.discount()|    let savings = order.discount();\n    order.subtotal_cents - savings|' orders.rs

"$bin" main -o preview.html
node "$root/tests/browser.mjs" --preview "$scratch/preview.html" "$root/assets/report"
