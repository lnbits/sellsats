# Sell Sats

Rust WASM migration of [LNbits SellCoins](https://github.com/lnbits/sellcoins/tree/7c81a01082362c57b495c645eac4112ac7623a61).
The [original license](LICENSE), tile and header artwork are retained.
For isolated FakeWallet evaluation only. Never enter real Stripe credentials
or use real funds. Existing Python databases are outside this build.

## Configure a shop

Create a product with a receiving wallet, a Lightning payout wallet, a
price and a fixed payout in sats. Products with the same shop title and
payment mode appear together. Share any active product's page or QR.
Pausing or deleting a product stops new orders while preserving existing
purchases. Storefront images use the bundled artwork.

Test checkout accepts sat invoices, with payouts capped at the purchase
amount. Stripe checkout uses the provider enabled in LNbits. Choose an ISO
currency and enter the price in whole currency units. Automatic conversion
uses the core exchange rate and subtracts the configured haircut. The
quote locks when the order is created. Archive or price changes cannot
alter an existing order. Each completed Stripe withdrawal owes a mandatory
**0.5% developer tribute** to `lnbits@nostr.com`, rounded down to whole
sats and paid from the payout wallet. Authorize this wallet under **Wallet
permissions** before taking orders.

## Withdrawals

The receipt URL is a bearer credential. Save it privately. Once the order
is paid, scan the QR with a compatible Lightning wallet or use **Copy LNURL**
to paste the withdrawal code into a mobile wallet. Each challenge is valid
for one exact payout. The component commits a reservation
before spending, and blocks reuse of a payout invoice across orders.
**Check payout** reconciles pending transfers. A confirmed failed attempt
issues a new challenge. When a checking ID is missing, a failure by hash
alone cannot reopen a payout. The operator must investigate unresolved
payments manually.

Tests simulate Stripe, exchange rates and the tribute address. Live Stripe
callbacks, disputes, chargebacks and independent Lightning clients remain
unverified. As in the original, customer messaging and automated refunds
are outside the active checkout workflow.

## Recovery

Settlement requires a matching owner, source, wallet, payment hash and amount.
The customer can reopen the private receipt to check the stored invoice status.
Use **Refresh invoice** to reconcile with the funding source. An order still
marked `issuing` needs manual investigation if the host did not return an
invoice reference. Never issue another payment based only on a timeout.

The extension fetches the developer invoice first, verifies its amount,
and reserves the hash before paying. A lookup failure spends nothing. The
operator can explicitly retry it or a confirmed failure. Check a reserved
tribute against the wallet. A missing or inconsistent result stays reserved.

When a payment reply is lost, only the operator can reconcile it. The
extension checks up to 1,000 tagged outgoing payments from the sending
wallet in the five minutes after the attempt began. A successful debit
must match the invoice hash, exact amount and unique wallet memo for
that attempt. A failed or missing match leaves the reservation in place
for manual investigation. No transfer is retried automatically.

Grant only the needed maximum per payment and enable external destinations
for the developer address. These limits apply per payment, not per day.

## Build and verification

Use Rust 1.96.1, Node.js 24 and Python 3.12. Point `LNBITS_CORE_PATH` at a
clean [LNbits dev checkout](https://github.com/lnbits/lnbits/commit/19b80723d1bc3a4207b03efc76819c7825fedb83)
with no instance configuration. Run the following in the extension checkout.

```sh
export LNBITS_CORE_PATH=/absolute/path/to/lnbits
(cd "$LNBITS_CORE_PATH" && uv sync --locked && npm ci --ignore-scripts && npx playwright install chromium)
rustup target add wasm32-wasip2
rustup component add clippy rustfmt
make check
make test-integration PYTHON="$LNBITS_CORE_PATH/.venv/bin/python"
(cd dist && shasum -a 256 -c SHA256SUMS)
```

The CI verify job builds the component from Rust, packages an installer ZIP,
checks the manifest, exercises the WIT imports and exports on a temporary
FakeWallet server, and runs activation and reactivation tests. Chromium
covers management and customer pages at 1440 and 390 pixels. Set
`SCREENSHOTS=1` for screenshots under `dist`. No provider credentials are
needed. The harness and bridge adapt code from LNbits offlinepos and
twentyone. See `LICENSE.offlinepos` and `LICENSE.twentyone`.
