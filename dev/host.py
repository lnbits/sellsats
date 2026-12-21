"""Exercise the actual LNbits extension manager in a disposable FakeWallet server."""

import asyncio
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import sys
import tempfile
from zipfile import ZipFile
from unittest.mock import patch
import httpx
import uvicorn

ROOT = Path(__file__).resolve().parents[1]
CORE = Path(os.environ["LNBITS_CORE_PATH"]).resolve()
CONFIG = json.loads((ROOT / "config.json").read_text())
EXT, VERSION = (CONFIG["id"], CONFIG["version"])
ZIP = ROOT / "dist" / f"{EXT}-{VERSION}.zip"
REGISTRY = "https://raw.githubusercontent.com/lnbits/lnbits-extensions-wasm/main/extensions-dev.json"
PUBLISHED = False
SOURCE = REGISTRY if PUBLISHED else "https://fixtures.invalid/extensions-dev.json"
ORIGINAL = None
ORIGINAL_MANIFEST = "https://fixtures.invalid/python.json"


def local_artifacts():
    """Only substitute external fixture bytes. The installer checks the digest."""
    from lnbits.core.models import extensions
    from wasmtime import Engine
    from wasmtime.component import Component

    with ZipFile(ZIP) as archive:
        engine = Engine()
        module = Component(engine, archive.read(f"{EXT}/" + CONFIG["wasm"]["module"]))
        exports = module.type.exports(engine)
        for export in CONFIG["wasm"]["exports"]:
            assert export["name"] in exports, export
    archive_url = f"https://fixtures.invalid/{ZIP.name}"
    details_url = "https://fixtures.invalid/config.json"
    release = dict(
        CONFIG,
        archive=archive_url,
        details_link=details_url,
        hash=hashlib.sha256(ZIP.read_bytes()).hexdigest(),
        repo=f"https://github.com/lnbits/{EXT}",
    )
    metadata = {SOURCE: {"extensions": [release]}, details_url: CONFIG}
    archives = {archive_url: ZIP}

    async def fetch(url, error_msg):
        return metadata[url]

    async def download(url, save_path):
        save_path.write_bytes(archives[url].read_bytes())

    extensions.extension_metadata_get = fetch
    extensions.download_url_async = download


async def check_missing_reply(api, url, request, wallet, expected):
    """Hash-only success, or a failed debit, must never release the reservation."""
    from lnbits.core.crud.payments import get_payments_paginated

    async def altered(**kwargs):
        assert kwargs["outgoing"] and not kwargs["incoming"]
        assert kwargs["wallet_id"] == wallet
        page = await get_payments_paginated(**kwargs)
        assert page.data
        page.data = [p.model_copy(update=change) for p in page.data]
        return page

    for change in (
        {"amount": 10000},
        {"memo": "different attempt"},
        {"status": "failed"},
    ):
        with patch("lnbits.core.crud.payments.get_payments_paginated", altered):
            rejected = await api.post(url + "/manage", json=request)
            assert rejected.status_code == 400, rejected.text
            assert "Do not retry" in rejected.text, rejected.text
    result = await api.post(url + "/manage", json=request)
    assert result.raise_for_status().json()["status"] == expected
    assert (await api.post(url + "/manage", json=request)).status_code == 400


async def run_tests(base):
    manager = "/api/v1/extension"
    endpoint = f"{manager}/{EXT}"
    async with httpx.AsyncClient(base_url=base, timeout=90, trust_env=False) as api:
        password = secrets.token_hex(18)
        login = await api.put(
            "/api/v1/auth/first_install",
            json={
                "username": "extension_admin",
                "password": password,
                "password_repeat": password,
                "first_install_token": "",
            },
        )
        token = login.raise_for_status().json()["access_token"]
        api.headers["Authorization"] = f"Bearer {token}"
        releases = (await api.get(endpoint + "/releases")).raise_for_status().json()
        matches = [
            r
            for r in releases
            if r["version"] == VERSION and r["source_repo"] == SOURCE
        ]
        assert len(matches) == 1, releases
        release = matches[0]
        assert release["hash"] == hashlib.sha256(ZIP.read_bytes()).hexdigest()
        assert {p["id"] for p in release["permissions"]} == {
            p["id"] for p in CONFIG["permissions"]
        }
        response = await api.post(
            manager,
            json={
                "ext_id": EXT,
                "archive": release["archive"],
                "source_repo": SOURCE,
                "version": VERSION,
                "permissions": release["permissions"],
            },
        )
        if response.is_error:
            raise RuntimeError(
                f"Install failed ({response.status_code}) {response.text[:400]}"
            )
        for action in ("deactivate", "activate", "enable"):
            result = await api.put(f"{endpoint}/{action}")
            assert result.raise_for_status().json()["success"], action
        print("Verified installation, permissions and reactivation", EXT, flush=True)
        url = "/api/v1/ext/" + EXT
        wallet = (
            (await api.post("/api/v1/wallet", json={"name": "Test"}))
            .raise_for_status()
            .json()
        )

        async def call(method, route, payload=None):
            result = await api.request(method, url + route, json=payload)
            if result.is_error:
                raise RuntimeError(
                    f"{EXT} {route}: {result.status_code} {result.text[:300]}"
                )
            return result.json()

        async with httpx.AsyncClient(base_url=base, trust_env=False) as guest:
            assert (await guest.get(url + "/dashboard")).status_code in {401, 403}
            assert (
                await guest.post(url + "/manage", json={"action": "create"})
            ).status_code in {401, 403}
        board = await call("GET", "/dashboard")
        assert "entries" in board, board
        data = dict(
            action="create",
            title="Fixture",
            wallet=wallet["id"],
            origin=base,
            description="Test",
            amount=10,
            currency="sat",
            price=10,
            sendWallet=wallet["id"],
        )
        entry = await call("POST", "/manage", data)
        assert entry["active"], entry
        path = "/view/" + entry["id"]
        shown = await call("GET", path)
        assert (
            "wallet" not in shown and "secret" not in shown and ("k1" not in shown)
        ), shown
        sale = await call(
            "POST",
            "/submit/" + entry["id"],
            dict(
                rating=500,
                tag="sample",
                comment="Good",
                name="buyer",
                email="a@example.org",
                sats=10,
            ),
        )
        assert sale["pr"], sale
        status = await call("GET", "/receipt/" + sale["id"])
        assert status["status"] == "pending", status
        payer = (
            (await api.post("/api/v1/wallet", json={"name": "Payer"}))
            .raise_for_status()
            .json()
        )
        (
            await api.put(
                "/users/api/v1/balance", json={"id": payer["id"], "amount": 5000}
            )
        ).raise_for_status()
        async with httpx.AsyncClient(
            base_url=base,
            headers={"X-Api-Key": payer["adminkey"]},
            trust_env=False,
            timeout=30,
        ) as buyer:
            (
                await buyer.post(
                    "/api/v1/payments", json={"out": True, "bolt11": sale["pr"]}
                )
            ).raise_for_status()
        for attempt in range(25):
            status = await call("GET", "/receipt/" + sale["id"])
            if status["status"] == "paid":
                break
            await asyncio.sleep(0.1)
        assert status["status"] == "paid", status
        assert status == await call("GET", "/receipt/" + sale["id"])
        print("Verified settlement and stable receipt", EXT, flush=True)
        claim = await call("GET", "/withdraw/" + sale["id"])
        assert claim["minWithdrawable"] == claim["maxWithdrawable"] == 10000
        (
            await api.put(
                "/users/api/v1/balance", json={"id": wallet["id"], "amount": 500}
            )
        ).raise_for_status()
        (
            await api.post(
                endpoint + "/permissions/background-payment",
                json={
                    "wallet_id": wallet["id"],
                    "max_amount": 25,
                    "destination_policy": "external_allowed",
                },
            )
        ).raise_for_status()
        dest = (
            (await api.post("/api/v1/wallet", json={"name": "Destination"}))
            .raise_for_status()
            .json()
        )
        async with httpx.AsyncClient(
            base_url=base,
            headers={"X-Api-Key": dest["adminkey"]},
            trust_env=False,
            timeout=30,
        ) as buyer:
            bill = (
                (
                    await buyer.post(
                        "/api/v1/payments",
                        json={"out": False, "amount": 10, "memo": "test claim"},
                    )
                )
                .raise_for_status()
                .json()
            )
            params = {"k1": claim["k1"], "pr": bill["bolt11"]}
            bad = await buyer.get(claim["callback"], params={**params, "k1": "invalid"})
            assert bad.json()["status"] == "ERROR"
            wrong = (
                (
                    await buyer.post(
                        "/api/v1/payments",
                        json={"out": False, "amount": 9, "memo": "mismatch"},
                    )
                )
                .raise_for_status()
                .json()
            )
            bad = await buyer.get(
                claim["callback"], params={**params, "pr": wrong["bolt11"]}
            )
            assert bad.json()["status"] == "ERROR"
            redemption = (
                (await buyer.get(claim["callback"], params=params))
                .raise_for_status()
                .json()
            )
            assert redemption["status"] == "OK", redemption
            duplicate = (
                (await buyer.get(claim["callback"], params=params))
                .raise_for_status()
                .json()
            )
            assert duplicate["status"] == "ERROR", duplicate
            assert (await buyer.get("/api/v1/wallet")).json()["balance"] == 10000
        print("Verified single-use withdrawal", EXT, flush=True)
        manifest = await api.get("/ext-manifest/sellsats/p/" + entry["id"])
        assert manifest.raise_for_status().json()["name"] == "Fixture"
        from types import SimpleNamespace
        from lnbits.settings import settings
        from lnbits.fiat.base import FiatInvoiceResponse, FiatPaymentStatus
        from lnbits.core.services.payments import create_invoice, pay_invoice
        from lnbits.core.wasm_ext.api.host import _pay_invoice_response

        lost = await call("POST", "/submit/" + entry["id"], {"expected": 10})
        await pay_invoice(wallet_id=payer["id"], payment_request=lost["pr"])
        lost_receipt = "/receipt/" + lost["id"]
        assert (await call("GET", lost_receipt))["status"] == "paid"
        claim = await call("GET", "/withdraw/" + lost["id"])
        outgoing = await create_invoice(
            wallet_id=dest["id"], amount=10, memo="Lost payout reply"
        )
        params = dict(k1=claim["k1"], pr=outgoing.bolt11)

        def lost_reply(payment):
            assert payment.success and payment.payment_hash == outgoing.payment_hash
            return _pay_invoice_response(payment).model_copy(
                update={"checking_id": None}
            )

        with patch("lnbits.core.wasm_ext.api.host._pay_invoice_response", lost_reply):
            result = await api.get(claim["callback"], params=params)
            assert result.json()["status"] == "ERROR"
        assert (await call("GET", lost_receipt))["status"] == "reserved"
        await check_missing_reply(
            api,
            url,
            dict(action="reconcile", order=lost["id"]),
            wallet["id"],
            "claimed",
        )
        assert (await call("GET", lost_receipt))["status"] == "claimed"
        assert (await api.get(claim["callback"], params=params)).json()[
            "status"
        ] == "ERROR"
        print("Verified lost payout reply against outgoing history", flush=True)

        class StripeFixture:
            paid = False

            async def create_invoice(self, amount, currency, **kwargs):
                assert currency == "USD" and amount == 1
                return FiatInvoiceResponse(
                    True, "fixture-checkout", "https://checkout.invalid/session"
                )

            async def get_invoice_status(self, checking_id):
                assert checking_id == "fixture-checkout"
                return FiatPaymentStatus(self.paid)

        stripe = StripeFixture()

        async def get_provider(name):
            assert name == "stripe"
            return stripe

        live = {
            **data,
            "title": "Fiat",
            "live": True,
            "price": 1,
            "currency": "usd",
            "auto": True,
            "haircut": 5,
        }
        disabled = await api.post(url + "/manage", json=live)
        assert disabled.status_code == 400
        calls = []

        async def fake_lnurl(data, wallet):
            assert str(data.lnurl) == "lnbits@nostr.com"
            calls.append(data.amount)
            return None, SimpleNamespace(pr=tribute.bolt11, successAction=None)

        with (
            patch.object(settings, "stripe_enabled", True),
            patch("lnbits.core.services.payments.get_fiat_provider", get_provider),
            patch(
                "lnbits.core.services.fiat_providers.get_fiat_provider", get_provider
            ),
            patch("lnbits.core.services.lnurl.fetch_lnurl_pay_request", fake_lnurl),
        ):
            fiat = await call("POST", "/manage", live)
            product = (await call("GET", "/view/" + fiat["id"]))["products"][0]
            assert product["payout"] == 950 and "sendWallet" not in product, product
            submit = "/submit/" + fiat["id"]
            assert (
                await api.post(url + submit, json={"expected": 925})
            ).status_code == 400
            order = await call("POST", submit, {"expected": 950})
            assert order["pr"] == "https://checkout.invalid/session"
            receipt = "/receipt/" + order["id"]
            assert (await call("GET", receipt))["pr"] == order["pr"]
            assert (await call("GET", "/withdraw/" + order["id"]))["status"] == "ERROR"
            stripe.paid = True
            await call("POST", "/manage", dict(action="refresh", order=order["id"]))
            paid = await call("GET", receipt)
            assert paid["status"] == "paid" and paid["sats"] == 950, paid
            await call("POST", "/manage", dict(action="delete", id=fiat["id"]))
            assert (await api.post(url + submit, json={})).status_code == 400
            claim = await call("GET", paid["withdraw"].removeprefix(url))
            assert claim["minWithdrawable"] == claim["maxWithdrawable"] == 950000
            (
                await api.put(
                    "/users/api/v1/balance", json={"id": wallet["id"], "amount": 5000}
                )
            ).raise_for_status()
            (
                await api.post(
                    endpoint + "/permissions/background-payment",
                    json={
                        "wallet_id": wallet["id"],
                        "max_amount": 1000,
                        "destination_policy": "external_allowed",
                    },
                )
            ).raise_for_status()
            failed_bill = await create_invoice(
                wallet_id=dest["id"], amount=950, memo="Definite failure"
            )

            async def decline(**kwargs):
                assert kwargs["max_sat"] == 950
                return SimpleNamespace(
                    checking_id="failed",
                    payment_hash=failed_bill.payment_hash,
                    status="failed",
                    amount=-950000,
                    fee=0,
                    pending=False,
                    success=False,
                )

            with patch("lnbits.core.services.payments.pay_invoice", decline):
                declined = await api.get(
                    claim["callback"],
                    params=dict(k1=claim["k1"], pr=failed_bill.bolt11),
                )
                assert declined.json()["status"] == "ERROR"
            new_claim = await call("GET", "/withdraw/" + order["id"])
            assert new_claim["k1"] != claim["k1"]
            reused = await api.get(
                claim["callback"],
                params=dict(k1=new_claim["k1"], pr=failed_bill.bolt11),
            )
            assert reused.json()["status"] == "ERROR"
            payout = await create_invoice(
                wallet_id=dest["id"], amount=950, memo="Payout"
            )
            tribute = await create_invoice(
                wallet_id=dest["id"], amount=4, memo="Developer tribute"
            )
            params = dict(k1=new_claim["k1"], pr=payout.bolt11)

            def initially_pending(payment):
                return _pay_invoice_response(payment).model_copy(
                    update=dict(status="pending", pending=True, success=False)
                )

            with patch(
                "lnbits.core.wasm_ext.api.host._pay_invoice_response", initially_pending
            ):
                result = await api.get(claim["callback"], params=params)
                assert result.json()["status"] == "ERROR"
            assert (await call("GET", receipt))["status"] == "reserved"
            assert (await api.get(claim["callback"], params=params)).json()[
                "status"
            ] == "ERROR"
            check = await call(
                "POST", "/manage", dict(action="reconcile", order=order["id"])
            )
            assert check["status"] == "claimed"
            assert (await call("GET", receipt))["status"] == "claimed"
            assert (await call("GET", receipt))["status"] == "claimed"
            assert calls == [4000], calls
            rows = (await call("GET", "/dashboard"))["orders"]
            assert (
                next(o for o in rows if o["id"] == order["id"])["tribute"]["status"]
                == "paid"
            )
        print(
            "Verified simulated Stripe, locked rate, failed and pending payouts, single live tribute",
            flush=True,
        )
        print("Verified owner and public routes", EXT, flush=True)
        browser = await asyncio.create_subprocess_exec(
            "node",
            "dev/browser.mjs",
            cwd=ROOT,
            env=dict(
                os.environ,
                BASE_URL=base,
                ADMIN_TOKEN=token,
                ENTRY_ID=entry["id"],
                FAKE_PAYER_KEY=payer["adminkey"],
            ),
        )
        if await browser.wait():
            raise RuntimeError("Browser verification failed")


async def test_server(data):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
        base = f"http://127.0.0.1:{port}"
        os.environ.update(
            HOST="127.0.0.1",
            PORT=str(port),
            LNBITS_BASEURL=base,
            LNBITS_BACKEND_WALLET_CLASS="FakeWallet",
            LNBITS_ADMIN_UI="true",
            LNBITS_ALLOW_NEW_ACCOUNTS="true",
            LNBITS_DATA_FOLDER=data,
            LNBITS_DATABASE_URL="",
            LNBITS_EXTENSIONS_PATH=data,
            LNBITS_WASM_EXTENSIONS_PATH=f"{data}/wasm_extensions",
            LNBITS_EXTENSIONS_MANIFESTS=json.dumps(
                [ORIGINAL_MANIFEST] if ORIGINAL else []
            ),
            LNBITS_EXTENSIONS_DEFAULT_INSTALL="[]",
            LNBITS_WASM_EXTENSIONS_MANIFESTS=json.dumps([SOURCE]),
            AUTH_HTTPS_ONLY="false",
            DEBUG="false",
            LNBITS_ENABLE_LOG_TO_FILE="false",
        )
        os.chdir(CORE)
        sys.path.insert(0, str(CORE))
        from lnbits.app import create_app
        from lnbits.settings import settings

        assert Path(settings.lnbits_path).resolve() == CORE / "lnbits"
        assert settings.lnbits_backend_wallet_class == "FakeWallet"
        if not PUBLISHED:
            local_artifacts()
        from lnbits.core import tasks
        from lnbits.utils import exchange_rates

        async def test_price(currency):
            return 100000.0

        async def test_rates(currency):
            return [("fixture", 100000.0)]

        tasks.btc_price_from_aggregator = exchange_rates.btc_price_from_aggregator = (
            test_price
        )
        tasks.btc_rates = exchange_rates.btc_rates = test_rates
        server = uvicorn.Server(uvicorn.Config(create_app(), log_level="warning"))
        serving = asyncio.create_task(server.serve(sockets=[sock]))
        try:
            async with asyncio.timeout(90):
                while not server.started:
                    if serving.done():
                        raise RuntimeError("Core failed to start")
                    await asyncio.sleep(0.05)
            await run_tests(base)
        finally:
            server.should_exit = True
            await asyncio.wait_for(serving, 15)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as data:
        asyncio.run(test_server(data))
