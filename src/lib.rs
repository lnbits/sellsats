use lnbits::extension::host as h;
use serde_json::{Value as V, json};
wit_bindgen::generate!({path:"wasm/sellsats.wit",world:"sellsats", generate_all});
type Res<T = V> = Result<T, &'static str>;
const APP: &str = "sellsats";
const E: &str = "entries";
const O: &str = "orders";
fn id() -> String {
    h::random_id(&h::RandomIdRequest { prefix: "r".into() }).id
}
fn now() -> u64 {
    h::now().timestamp
}
fn text<'a>(v: &'a V, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn field<'a>(v: &'a V, k: &str) -> Res<&'a str> {
    let t = text(v, k);
    if t.is_empty() || t.len() > 2000 {
        return Err("Missing or invalid field");
    }
    Ok(t)
}
fn num(v: &V, k: &str) -> u64 {
    v[k].as_u64()
        .or_else(|| text(v, k).parse().ok())
        .unwrap_or_default()
}
fn bounded(v: &V, k: &str, max: u64) -> Res<u64> {
    let n = num(v, k);
    if n == 0 || n > max {
        Err("Amount out of range")
    } else {
        Ok(n)
    }
}
fn tx<T>(f: impl FnOnce(&str) -> Res<T>) -> Res<T> {
    let t = h::storage_start_transaction();
    match f(&t.tx_id) {
        Ok(x) if h::storage_commit_transaction(&t).ok => Ok(x),
        Ok(_) => Err("Commit uncertain"),
        Err(e) => {
            h::storage_rollback_transaction(&t);
            Err(e)
        }
    }
}
fn decode(row: &V) -> Res {
    serde_json::from_str(text(row, "data_json")).map_err(|_| "Invalid record")
}
fn get(table: &str, key: &str, t: Option<&str>) -> Res {
    if key.is_empty() || key.len() > 128 {
        return Err("Invalid ID");
    }
    let r = h::storage_get(&h::StorageGetRequest {
        table: table.into(),
        id: key.into(),
        tx_id: t.map(Into::into),
    });
    decode(&serde_json::from_str(&r.data_json.ok_or("Not found")?).map_err(|_| "Invalid row")?)
}
fn put(table: &str, v: &V, t: Option<&str>) -> Res<()> {
    let mut row = json!({"id":field(v,"id")?,"parent":text(v,"parent"),"data_json":v.to_string()});
    if table == O || table == E {
        row["wallet"] = json!(text(v, "wallet"));
        row["provider"] = json!(text(v, "provider"));
    }
    if table == O {
        row["sort_key"] = json!(format!("{:020}-{}", num(v, "created"), field(v, "id")?));
        row["state"] = v["status"].clone();
    } else if table == E {
        row["state"] = json!(if v["active"] == true {
            "active"
        } else {
            "inactive"
        });
    }
    if !h::storage_set(&h::StorageSetRequest {
        table: table.into(),
        data_json: row.to_string(),
        tx_id: t.map(Into::into),
    })
    .ok
    {
        return Err("Storage failed");
    }
    Ok(())
}
fn change(table: &str, key: &str, f: impl FnOnce(&mut V) -> Res<()>) -> Res {
    tx(|t| {
        let mut v = get(table, key, Some(t))?;
        f(&mut v)?;
        put(table, &v, Some(t))?;
        Ok(v)
    })
}
fn rows(table: &str, filter: V, offset: u32) -> Res<Vec<V>> {
    let r = h::storage_get_paginated(&h::StoragePaginatedRequest {
        table: table.into(),
        filters_json: filter.to_string(),
        search: String::new(),
        search_fields: vec![],
        sort_by: if table == O { "sort_key" } else { "id" }.into(),
        descending: table == O,
        limit: 100,
        offset,
        tx_id: None,
    });
    let page: Vec<V> = serde_json::from_str(&r.rows_json).map_err(|_| "Invalid list")?;
    page.iter().map(decode).collect()
}
fn wallet_list() -> Vec<V> {
    h::list_user_wallets(&h::WalletsRequest { wallet_type: None })
        .wallets
        .into_iter()
        .filter(|w| matches!(w.wallet_type.as_str(), "lightning" | "fiat"))
        .map(|w| json!({"id":w.id,"name":w.name,"type":w.wallet_type,"ready":w.receiving_ready}))
        .collect()
}
fn owner_view(mut v: V) -> V {
    for k in ["challenge", "pr"] {
        v.as_object_mut().unwrap().remove(k);
    }
    v
}
fn dashboard(v: V) -> Res {
    let offset = num(&v, "offset").min(1_000_000) as u32;
    let entries: Vec<_> = rows(E, json!({}), offset)?
        .into_iter()
        .map(owner_view)
        .collect();
    let orders: Vec<_> = rows(O, json!({}), offset)?
        .into_iter()
        .map(owner_view)
        .collect();
    Ok(
        json!({"entries":entries,"orders":orders,"wallets":wallet_list(),"providers":h::list_fiat_providers().providers}),
    )
}
fn manage(v: V) -> Res {
    match text(&v, "action") {
        "create" => {
            let origin = field(&v, "origin")?;
            let url = url::Url::parse(origin).map_err(|_| "Invalid origin")?;
            if url.origin().ascii_serialization() != origin
                || !(url.scheme() == "https"
                    || url.scheme() == "http"
                        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
            {
                return Err("Use the LNbits HTTPS origin");
            }
            let wallet = text(&v, "wallet");
            if !wallet_list().iter().any(|w| w["id"] == wallet) {
                return Err("Select an owned wallet");
            }
            let mut e = json!({"id":id(),"origin":origin,"title":field(&v,"title")?,"description":text(&v,"description"),"wallet":wallet,"active":true,"created":now()});
            configure(&mut e, &v)?;
            put(E, &e, None)?;
            Ok(owner_view(e))
        }
        "edit" => {
            let key = field(&v, "id")?;
            let mut e = get(E, key, None)?;
            if e["deleted"] == true {
                return Err("Archived product");
            }
            if v.get("wallet").is_some() {
                let wallet = field(&v, "wallet")?;
                if !wallet_list().iter().any(|w| w["id"] == wallet) {
                    return Err("Select an owned wallet");
                }
                e["wallet"] = json!(wallet);
            }
            e["title"] = json!(field(&v, "title")?);
            e["description"] = json!(text(&v, "description"));
            configure(&mut e, &v)?;
            // Wallet and provider lookups must run outside a storage transaction.
            // Every export uses the shared per-owner lock.
            put(E, &e, None)?;
            Ok(owner_view(e))
        }
        "refresh" => {
            let key = field(&v, "order")?;
            let o = get(O, key, None)?;
            if o["status"] != "pending" {
                return Err("No pending invoice");
            }
            let status = h::refresh_payment(&h::RefreshPaymentRequest {
                wallet_id: field(&o, "wallet")?.into(),
                checking_id: field(&o, "hash")?.into(),
            });
            if status.payment_hash != o["hash"] || status.amount_msat != num(&o, "msat") {
                return Err("Invoice identity mismatch");
            }
            // Follow up via the source-bound public receipt for settlement.
            Ok(json!({"status":status.status,"checkReceipt":key}))
        }
        "tribute" => tribute::reconcile(field(&v, "order")?),
        "toggle" => Ok(owner_view(change(E, field(&v, "id")?, |e| {
            if e["deleted"] == true {
                return Err("Archived product");
            }
            e["active"] = json!(e["active"] != true);
            Ok(())
        })?)),
        _ => admin(v),
    }
}
fn active(key: &str) -> Res {
    let e = get(E, key, None)?;
    if e["active"] != true {
        return Err("Disabled");
    }
    Ok(e)
}
fn public(e: &V) -> V {
    let mut out = json!({});
    for k in [
        "title",
        "description",
        "amount",
        "currency",
        "price",
        "auto",
        "haircut",
        "shop",
        "subtitle",
    ] {
        if !e[k].is_null() {
            out[k] = e[k].clone()
        }
    }
    out
}
struct Port;
fn run(raw: String, f: fn(V) -> Res, lnurl: bool) -> String {
    let result = serde_json::from_str(&raw)
        .map_err(|_| "Invalid JSON")
        .and_then(f);
    let (status, body) = match result {
        Ok(x) => (200, x),
        Err(reason) if lnurl => (200, json!({"status":"ERROR","reason":reason})),
        Err(reason) => (400, json!({"detail":reason})),
    };
    json!({"status":status,"headers":{"cache-control":"private, no-store"},"body":body}).to_string()
}
mod debit;
mod tribute;
impl Guest for Port {
    fn manifest(raw: String) -> String {
        let v: V = serde_json::from_str(&raw).unwrap_or_default();
        let Ok(e) = active(text(&v, "id")) else {
            return "{}".into();
        };
        json!({"name":e["title"],"description":e["description"],"theme_color":"#1F2234","icons":[{"src":format!("/ext-assets/{APP}/assets/icon.png"),"sizes":"128x128"}]}).to_string()
    }
    fn manage(s: String) -> String {
        run(s, manage, false)
    }
    fn dashboard(s: String) -> String {
        run(s, dashboard, false)
    }
    fn show(s: String) -> String {
        run(s, show, false)
    }
    fn submit(s: String) -> String {
        run(s, submit, false)
    }
    fn receipt(s: String) -> String {
        run(s, receipt, false)
    }
    fn withdraw(s: String) -> String {
        run(s, withdraw, true)
    }
    fn redeem(s: String) -> String {
        run(s, redeem, true)
    }
    fn settle(s: String) -> String {
        run(s, settle, false)
    }
}
export!(Port);
#[test]
fn public_data_omits_keys() {
    let row = json!({"title":"shop","secret":"redact","k1":"redact","wallet":"redact","access":"redact","privateKey":"redact"});
    assert_eq!(public(&row), json!({"title":"shop"}));
}
#[test]
fn rejects_bad_amounts() {
    for x in [
        json!({"n":-1}),
        json!({"n":0}),
        json!({"n":"NaN"}),
        json!({"n":101}),
    ] {
        assert!(bounded(&x, "n", 100).is_err())
    }
    assert_eq!(bounded(&json!({"n":"100"}), "n", 100), Ok(100));
}

fn configure(e: &mut V, v: &V) -> Res<()> {
    if text(e, "title").len() > 100 || text(e, "description").len() > 2000 {
        return Err("Title or description too long");
    }
    if text(v, "shop").len() > 100 || text(v, "subtitle").len() > 500 {
        return Err("Shop title or description too long");
    }
    let wallets = wallet_list();
    if v["live"] != true
        && !wallets
            .iter()
            .any(|w| w["id"] == e["wallet"] && w["type"] == "lightning")
    {
        return Err("Test orders require a Lightning receiving wallet");
    }
    let target = field(v, "sendWallet")?;
    if !wallets
        .iter()
        .any(|w| w["id"] == target && w["type"] == "lightning")
    {
        return Err("Select a Lightning payout wallet");
    }
    let price = bounded(v, "price", 1_000_000)?;
    let haircut = match &v["haircut"] {
        V::Null => 0,
        n => n.as_u64().ok_or("Invalid haircut")?,
    };
    if haircut >= 100 {
        return Err("Invalid fee");
    }
    let live = v["live"] == true;
    let currency = if live {
        field(v, "currency")?.to_uppercase()
    } else {
        "SAT".into()
    };
    if live
        && (currency.len() != 3
            || !currency.bytes().all(|b| b.is_ascii_uppercase())
            || currency == "SAT")
    {
        return Err("Choose an ISO currency");
    }
    if live
        && !h::list_fiat_providers()
            .providers
            .iter()
            .any(|name| name == "stripe")
    {
        return Err("Enable Stripe for this account in LNbits");
    }
    if live
        && !lnbits::extension::utils_currencies::list_currencies()
            .currencies
            .contains(&currency)
    {
        return Err("Currency unavailable");
    }
    e["live"] = json!(live);
    e["shop"] = json!(text(v, "shop"));
    e["subtitle"] = json!(text(v, "subtitle"));
    e["parent"] = e["shop"].clone();
    e["currency"] = json!(currency);
    e["price"] = json!(price);
    e["haircut"] = json!(haircut);
    e["provider"] = json!(if live { "stripe" } else { "" });
    e["sendWallet"] = json!(target);
    e["auto"] = json!(v["auto"] == true);
    e["amount"] = if e["auto"] == true {
        V::Null
    } else {
        json!(bounded(v, "amount", 1000000000)?)
    };
    if !live && (e["auto"] == true || num(e, "amount") > price) {
        return Err("Test orders cannot pay more than the invoice");
    }
    Ok(())
}
fn net(sats: u64, fee: u64) -> Res<u64> {
    sats.checked_mul(100u64.checked_sub(fee).ok_or("Invalid haircut")?)
        .map(|total| total / 100)
        .filter(|n| *n > 0 && *n <= 1_000_000_000)
        .ok_or("Invalid payout")
}
fn submit(v: V) -> Res {
    let e = active(field(&v, "id")?)?;
    let price = num(&e, "price");
    let payout = quote(&e)?;
    if (v.get("expected").is_some() && num(&v, "expected") != payout)
        || (v.get("price").is_some() && v["price"] != e["price"])
        || (v.get("currency").is_some() && v["currency"] != e["currency"])
    {
        return Err("The quote changed. Refresh the product page to review the new amount.");
    }
    order(
        &e,
        price,
        json!({"payout":payout,"sendWallet":e["sendWallet"]}),
    )
}
fn deliver(out: &mut V, o: &V) -> Res<()> {
    out["sats"] = o["available"].clone();
    out["withdraw"] = json!(format!("/api/v1/ext/sellsats/withdraw/{}", field(o, "id")?));
    Ok(())
}
fn debit(o: &V, amount: u64) -> Res<String> {
    if amount != num(o, "available") {
        return Err("Invoice amount must match the order");
    }
    Ok(field(&o["details"], "sendWallet")?.into())
}
fn quote(e: &V) -> Res<u64> {
    if e["auto"] == true {
        net(
            convert(num(e, "price"), text(e, "currency"))?,
            num(e, "haircut"),
        )
    } else {
        bounded(e, "amount", 1_000_000_000)
    }
}
#[test]
fn rounds_down_and_rejects_empty_payout() {
    assert_eq!(net(199, 5).unwrap(), 189);
    assert!(net(1, 99).is_err());
    assert!(net(100, 101).is_err())
}

fn order(e: &V, amount: u64, details: V) -> Res {
    if amount == 0 || amount > 2_100_000_000_000_000 {
        return Err("Invalid invoice amount");
    }
    let mut o = json!({"id":challenge(),"parent":e["id"],"wallet":e["wallet"],"title":e["title"],"currency":e["currency"],"origin":e["origin"],"provider":text(e,"provider"),"amount":amount,"msat":amount*1000,"created":now(),"status":"issuing","details":details});
    reserve(e, &o)?;
    let source_id = field(&o, "id")?.to_owned();
    let memo = field(e, "title")?.to_owned();
    let (hash, pr, msat) = if !text(e, "provider").is_empty() {
        let r = h::create_fiat_invoice_public(&h::FiatInvoiceRequest {
            source_id: source_id.clone(),
            amount: num(e, "price") as f64,
            currency: field(e, "currency")?.into(),
            memo,
        });
        if r.amount_msat <= 0
            || r.fiat_provider != "stripe"
            || !r.payment_request.starts_with("https://")
        {
            return Err("Unexpected fiat checkout");
        }
        (
            r.payment_hash,
            r.payment_request,
            r.amount_msat.unsigned_abs(),
        )
    } else {
        let inv = h::create_invoice_public(&h::InvoicePublicRequest {
            source_id: source_id.clone(),
            amount: amount as f64,
            currency: "sat".into(),
            memo,
            extra: vec![],
            description_hash: None,
            unhashed_description: None,
        });
        (inv.payment_hash, inv.payment_request, amount * 1000)
    };
    if hash.is_empty() || pr.is_empty() || msat == 0 {
        return Err("Invoice binding unavailable");
    }
    o["hash"] = json!(hash);
    o["pr"] = json!(pr);
    o["msat"] = json!(msat);
    o["status"] = json!("pending");
    change(O, &source_id, |r| {
        if r["status"] != "issuing" {
            return Err("Invoice changed");
        }
        *r = o.clone();
        Ok(())
    })?;
    Ok(
        json!({"id":source_id,"pr":pr,"amount":amount,"routes":[],"successAction":{"tag":"url","description":"View receipt","url":format!("{}/ext/{APP}/r/{source_id}",text(e,"origin"))}}),
    )
}
fn matches(o: &V, event: &V) -> bool {
    event["status"] == "success"
        && event["pending"] == false
        && event["extension"] == APP
        && event["walletId"] == o["wallet"]
        && event["paymentHash"] == o["hash"]
        && event["amount"] == o["msat"]
        && event["extra"]["source_id"] == o["id"]
        && num(o, "msat") > 0
        && !text(o, "hash").is_empty()
}
fn settle(event: V) -> Res {
    let key = field(&event["extra"], "source_id")?;
    let o = get(O, key, None)?;
    if !matches(&o, &event) {
        return Err("Unrelated payment");
    }
    fulfill(key)?;
    Ok(json!({"ok":true}))
}
fn fulfill(key: &str) -> Res<()> {
    tx(|t| {
        let mut o = get(O, key, Some(t))?;
        if o["status"] != "pending" && o["status"] != "failed" {
            return Ok(());
        }
        o["status"] = json!("paid");
        o["settled"] = json!(now());
        o["challenge"] = json!(challenge());
        o["available"] = o["details"]["payout"].clone();
        put(O, &o, Some(t))
    })
}
fn receipt(v: V) -> Res {
    let key = field(&v, "id")?;
    let mut o = get(O, key, None)?;
    if o["status"] == "pending" || o["status"] == "failed" {
        let s = h::invoice_status(&h::InvoiceStatusRequest {
            payment_hash: field(&o, "hash")?.into(),
            source_id: key.into(),
        });
        if s.paid
            && !s.failed
            && !s.pending
            && i128::from(s.amount_msat) == i128::from(num(&o, "msat"))
        {
            fulfill(key)?;
            o = get(O, key, None)?;
        } else if s.failed && !s.pending && !s.paid && o["status"] == "pending" {
            change(O, key, |row| {
                if row["status"] != "pending" {
                    return Err("Invoice changed");
                }
                row["status"] = json!("failed");
                Ok(())
            })?;
            return Ok(json!({"status":"failed","amount":o["amount"]}));
        }
    }
    if o["tribute"]["status"] == "due" {
        tribute::pay(&o)?;
    }
    let mut out = json!({"status":o["status"],"amount":o["amount"],"title":o["title"],"currency":o["currency"]});
    if o["status"] == "pending" {
        out["pr"] = o["pr"].clone();
    }
    if o["status"] == "paid" {
        deliver(&mut out, &o)?
    }
    Ok(out)
}
#[test]
fn settlement_is_bound_to_the_invoice() {
    let o = json!({"wallet":"w","hash":"h","id":"a","msat":1000});
    let v = json!({"walletId":"w","paymentHash":"h","extension":APP,"status":"success","amount":1000,"pending":false,"extra":{"source_id":"a"}});
    assert!(matches(&o, &v));
    for k in [
        "walletId",
        "paymentHash",
        "extension",
        "status",
        "amount",
        "pending",
        "extra",
    ] {
        let mut bad = v.clone();
        bad[k] = V::Null;
        assert!(!matches(&o, &bad))
    }
}

fn convert(amount: u64, currency: &str) -> Res<u64> {
    use lnbits::extension::utils_currencies as fx;
    let n = if matches!(currency, "SAT" | "SATS") {
        amount
    } else {
        fx::fiat_to_sats(&fx::Conversion {
            currency: currency.into(),
            amount: amount as f64,
        })
        .amount_sat
    };
    if n == 0 || n > 21000000000000 {
        return Err("Invalid conversion");
    }
    Ok(n)
}

use lnbits::extension::utils_lightning as bolt;
fn challenge() -> String {
    bolt::random_secret_and_hash(bolt::RandomSecretAndHashRequest { length: 32 }).secret
}
fn withdraw(v: V) -> Res {
    let k = field(&v, "id")?;
    let o = get(O, k, None)?;
    if o["status"] != "paid" || num(&o, "available") == 0 {
        return Err("Unavailable");
    }
    let max = bounded(&o, "available", 1000000000)? * 1000;
    Ok(
        json!({"tag":"withdrawRequest","callback":format!("{}/api/v1/ext/{APP}/redeem/{k}",text(&o,"origin")),"k1":field(&o,"challenge")?,"maxWithdrawable":max,"minWithdrawable":max,"defaultDescription":o["title"]}),
    )
}
fn check_claim(o: &V, token: &str) -> Res<()> {
    let expected = text(o, "challenge");
    if o["status"] != "paid"
        || token.is_empty()
        || token.len() != expected.len()
        || token
            .bytes()
            .zip(expected.bytes())
            .fold(0, |acc, (a, b)| acc | (a ^ b))
            != 0
    {
        return Err("Invalid or used claim");
    }
    Ok(())
}
fn redeem(v: V) -> Res {
    let k = field(&v, "id")?;
    let token = field(&v, "k1")?;
    check_claim(&get(O, k, None)?, token)?;
    let invoice = bolt::Bolt11Request {
        bolt11: text(&v, "pr").into(),
    };
    if invoice.bolt11.is_empty() || invoice.bolt11.len() > 8192 {
        return Err("Invoice required");
    }
    let msat = bolt::invoice_amount_msat(&invoice)
        .amount_msat
        .ok_or("Amount required")?;
    if msat == 0 || !msat.is_multiple_of(1000) || msat > 1_000_000_000_000 {
        return Err("Invalid amount");
    }
    let hash = bolt::invoice_payment_hash(&invoice).payment_hash;
    let memo = format!("Sell Sats withdrawal {}", id());
    let wallet = tx(|t| {
        let mut o = get(O, k, Some(t))?;
        check_claim(&o, token)?;
        let wallet = debit(&o, msat / 1000)?;
        if hash == o["hash"]
            || h::storage_get(&h::StorageGetRequest {
                table: "attempts".into(),
                id: hash.clone(),
                tx_id: Some(t.into()),
            })
            .data_json
            .is_some()
        {
            return Err("Use a new invoice");
        }
        put(
            "attempts",
            &json!({"id":hash,"parent":k,"msat":msat,"started":now(),"memo":memo}),
            Some(t),
        )?;
        o["status"] = json!("reserved");
        o["outgoing"] = json!(hash);
        o["claimedMsat"] = json!(msat);
        o["checking"] = V::Null;
        put(O, &o, Some(t))?;
        Ok(wallet)
    })?;
    let response = h::pay_invoice(&h::PayInvoiceRequest {
        wallet_id: wallet,
        payment_request: invoice.bolt11,
        max_sat: Some(msat / 1000),
        description: memo,
        extra: vec![],
    });
    if !response.ok
        || response.payment_hash.as_deref() != Some(&hash)
        || response.amount_msat != msat
        || response.checking_id.as_deref().is_none_or(str::is_empty)
    {
        return Err("Payout unconfirmed. Contact the operator and do not retry.");
    }
    let final_order = finish(
        k,
        &hash,
        response.checking_id,
        response.status.as_deref(),
        response.pending,
        response.success,
    )?;
    if final_order["status"] == "paid" {
        return Err("Payment failed. Rescan to obtain a new challenge.");
    }
    if final_order["status"] != "claimed" {
        return Err("Payment pending. Do not retry.");
    }
    // The customer's invoice has settled. Keep their LNURL success independent
    // of the separate developer payment, visible to the operator in Activity.
    match tribute::pay(&final_order) {
        Ok(()) => Ok(json!({"status":"OK"})),
        Err(reason) => Ok(json!({"status":"OK","warning":reason})),
    }
}

fn outcome(status: Option<&str>, pending: bool, success: bool) -> &'static str {
    match (status, pending, success) {
        (Some("success"), false, true) => "claimed",
        (Some("failed"), false, false) => "paid",
        _ => "reserved",
    }
}

fn finish(
    key: &str,
    hash: &str,
    checking: Option<String>,
    status: Option<&str>,
    pending: bool,
    success: bool,
) -> Res {
    let next = outcome(status, pending, success);
    change(O, key, |o| {
        if o["status"] != "reserved" || o["outgoing"] != hash {
            return Err("Payout changed");
        }
        o["checking"] = json!(checking);
        o["status"] = json!(next);
        if next == "paid" {
            // Previous invoice remains blocked in attempts, even after failure.
            o["challenge"] = json!(challenge());
        } else if next == "claimed" && o["provider"] == "stripe" {
            // Mandatory 0.5% live developer tribute, rounded down as in SellCoins.
            o["tribute"] = tribute::due(
                field(&o["details"], "sendWallet")?,
                num(o, "available") / 200,
            );
        }
        Ok(())
    })
}

fn reconcile(key: &str) -> Res {
    let o = get(O, key, None)?;
    if o["status"] != "reserved" {
        return Err("Order has no unresolved payout");
    }
    let hash = field(&o, "outgoing")?;
    let wallet = field(&o["details"], "sendWallet")?;
    let msat = num(&o, "claimedMsat");
    let updated = if text(&o, "checking").is_empty() {
        let attempt = get("attempts", hash, None)?;
        if attempt["parent"] != key || attempt["msat"] != msat {
            return Err("Payout attempt mismatch");
        }
        debit::confirm(wallet, hash, msat, &attempt)?;
        finish(key, hash, None, Some("success"), false, true)?
    } else {
        let checking = field(&o, "checking")?;
        let status = h::refresh_payment(&h::RefreshPaymentRequest {
            wallet_id: wallet.into(),
            checking_id: checking.into(),
        });
        if status.payment_hash != hash
            || status.amount_msat != msat
            || status.checking_id != checking
        {
            return Err("Payout does not match the recorded invoice");
        }
        finish(
            key,
            hash,
            Some(status.checking_id),
            Some(&status.status),
            status.pending,
            status.success,
        )?
    };
    Ok(json!({"status":updated["status"],"checkReceipt":key}))
}

#[test]
fn reservations_reopen_only_after_a_definite_failure() {
    assert_eq!(outcome(None, false, false), "reserved");
    assert_eq!(outcome(Some("failed"), true, false), "reserved");
    assert_eq!(outcome(Some("failed"), false, true), "reserved");
    assert_eq!(outcome(Some("failed"), false, false), "paid");
    assert_eq!(outcome(Some("success"), false, true), "claimed");
    assert_eq!(outcome(Some("success"), true, true), "reserved");
}
#[test]
fn invoice_must_match_the_locked_payout() {
    let order = json!({"available":100,"details":{"sendWallet":"w"}});
    assert_eq!(debit(&order, 100).unwrap(), "w");
    assert!(debit(&order, 99).is_err());
    assert!(debit(&order, 101).is_err());
}
#[test]
fn cannot_reuse_claim() {
    let mut o = json!({"status":"paid","challenge":"x"});
    assert!(check_claim(&o, "x").is_ok());
    assert!(check_claim(&o, "y").is_err());
    o["status"] = json!("reserved");
    assert!(check_claim(&o, "x").is_err())
}

fn show(v: V) -> Res {
    let e = active(field(&v, "id")?)?;
    let mut result = public(&e);
    let page = h::storage_get_paginated(&h::StoragePaginatedRequest {
        table: E.into(),
        filters_json: json!({"parent":e["parent"],"state":"active","provider":e["provider"]})
            .to_string(),
        search: String::new(),
        search_fields: vec![],
        sort_by: "id".into(),
        descending: false,
        limit: 12,
        offset: num(&v, "offset").min(1_000_000) as u32,
        tx_id: None,
    });
    let items: Vec<V> = serde_json::from_str(&page.rows_json).map_err(|_| "Invalid products")?;
    let products = items
        .iter()
        .map(|row| {
            let p = decode(row)?;
            let mut item = public(&p);
            item["id"] = p["id"].clone();
            item["payout"] = json!(quote(&p)?);
            Ok(item)
        })
        .collect::<Res<Vec<_>>>()?;
    result["products"] = json!(products);
    result["total"] = json!(page.total);
    Ok(result)
}
fn admin(v: V) -> Res {
    match text(&v, "action") {
        "reconcile" => reconcile(field(&v, "order")?),
        "delete" => change(E, field(&v, "id")?, |e| {
            e["deleted"] = json!(true);
            e["active"] = json!(false);
            Ok(())
        }),
        _ => Err("Unsupported action"),
    }
}
fn reserve(_: &V, o: &V) -> Res<()> {
    put(O, o, None)
}
