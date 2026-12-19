"""Cross-check live `zakurad` PR #3029 wallet results before passing a clip."""

import base64
import re
from urllib.parse import parse_qs, urlsplit

NAMES = [
    "direct-full-key-hybrid-payment",
    "direct-seed-restore-ovk-recovery",
    "refused-ecdh-only-and-sweep",
    "mixed-1120b-direct-and-pir-interop",
    "sync-comparison-direct-vs-pir",
]


def stem(case):
    return f"{case:02d}-{NAMES[case - 1]}"


STAGES = {
    1: "request paste pay incoming",
    2: "backup wipe offline burst restoring restore history",
    3: "refusedNotice sweepReview sweeping swept",
    4: "quote sendMixed receivedDirect receivedPir",
    5: "burstMine syncDirect directResult syncPir pirResult",
}
QR_STAGES = ("request",)
OWNERS = {
    1: "bob alice alice bob",
    2: "morgan empty empty empty empty morgan morgan",
    3: "sam sam sam sam",
    4: "alice alice bob carol",
    5: "bob bob bob carol carol",
}

LOGO_FILTER = "crop=116:42:210:106,blackframe=amount=93:threshold=150"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_qr(payload, event):
    """Validate Bob's full-key hybrid payment request URI."""
    uri = urlsplit(payload.decode("ascii"))
    keys = parse_qs(uri.query, keep_blank_values=True, strict_parsing=True).get("req-pqek", [])
    require(
        uri.scheme == "zcash"
        and uri.path.startswith("uregtest1")
        and not uri.netloc
        and not uri.fragment
        and len(keys) == 1
        and re.fullmatch(r"[a-zA-Z0-9_-]{1579}", keys[0]),
        "invalid full-key hybrid request URI",
    )
    key = base64.b64decode(keys[0] + "=", altchars=b"-_", validate=True)
    require(
        len(key) == event["keyBytes"] == 1184
        and base64.urlsafe_b64encode(key).rstrip(b"=") == keys[0].encode("ascii"),
        "invalid ML-KEM-768 encapsulation key encoding",
    )


def verify(rows):
    groups = {}
    require(
        len(rows) == sum(len(seq.split()) for seq in STAGES.values()),
        f"wrong number of frames: {len(rows)}",
    )
    require(
        [r["case"] for r in rows] == [n for n, seq in STAGES.items() for _ in seq.split()],
        "case order",
    )
    for number, sequence in STAGES.items():
        events = [r for r in rows if r["case"] == number]
        require([r["stage"] for r in events] == sequence.split(), f"case {number} incomplete")
        require([r["owner"] for r in events] == OWNERS[number].split(), f"case {number} ownership")
        groups[number] = events
        for index, row in enumerate(events):
            name = f"{number} / {row['stage']}"
            require(row.get("pointerParked") is True, f"{name} pointer over wallet")
            require(
                row["step"] == index and row["last"] == (index == len(events) - 1),
                f"{name} order",
            )
            require(
                row["tip"] >= 100 and (not index or row["tip"] >= events[index - 1]["tip"]),
                f"{name} tip",
            )
            require(
                row["time"] == 0 if not index else row["time"] > events[index - 1]["time"],
                f"{name} time",
            )
            if row["last"]:
                require(re.fullmatch("[a-f0-9]{64}", row["tipHash"]), f"{name} node hash")
            if "txid" in row:
                require(re.fullmatch("[a-f0-9]{64}", row["txid"]), f"{name} txid")
            if row["stage"] in QR_STAGES:
                require(re.fullmatch("[a-f0-9]{64}", row["qrSha256"]), f"{name} QR hash")
                require(row.get("clipboardVerified") is True, f"{name} unverified clipboard")
                require(row.get("shareVerified") is True, f"{name} unverified share")
                require(row.get("copied") is True, f"{name} missing copy toast")
                require(
                    row["keyBytes"] == 1184
                    and row["rawReceiverBytes"] == 1228
                    and row["rawReceiverUrParts"] == 9
                    and row["uriUrParts"] == 13,
                    f"{name} receiver/UR size check",
                )

    # Case 01: Direct full-key hybrid payment (zero PIR, zero registration)
    req, paste, pay, incoming = groups[1]
    require(
        req["balance"] == req["registered"] == 0
        and req["pirRequests"] == req["registryHttp"] == 0
        and paste["pirRequests"] == paste["registryHttp"] == 0
        and incoming["pirRequests"] == incoming["registryHttp"] == 0
        and req["qrSha256"] == paste["qrSha256"]
        and pay["variant"] == 2
        and pay["bytes"] == 1088
        and pay["fee"] == pay["logical"] * pay["marginal"]
        and pay["marginal"] == 5000
        and pay["logical"] == 11
        and pay["txid"] == incoming["txid"]
        and incoming["balance"] == incoming["amount"] == pay["amount"],
        "case 01 direct hybrid invariants",
    )

    # Case 02: Direct seed restore & ovk_hybrid sender recovery
    backup, wipe, off1, off2, _, restored, history = groups[2]
    require(
        wipe["erased"] is True
        and restored["pirRequests"] == 0
        and restored["sentRecovered"] == 1
        and restored["receivedCount"] >= 3
        and restored["receivedPayments"] == 3
        and restored["changeNotes"] == 1
        and restored["sentFee"] == 50000
        and restored["balance"] == backup["balance"] + off1["amount"] + off2["amount"]
        and history["notes"] == history["expectedNotes"] == 4
        and history["balance"] == restored["balance"],
        "case 02 restore & ovk_hybrid invariants",
    )

    # Case 03: Refused ECDH-only payment & sweep (+ coinbase exemption)
    refused, review, _, swept = groups[3]
    require(
        refused["refused"] is True
        and refused["rejected"] is True
        and refused["coinbaseExempt"] is True
        and refused["balance"] == 0
        and refused["variant"] == 0
        and refused.get("detailsChecked") is True
        and review["fee"] == swept["fee"] == swept["logical"] * swept["marginal"]
        and swept["logical"] == 10
        and swept["marginal"] == 5000
        and swept["variant"] == 2
        and swept["bytes"] == 1088
        and swept["balance"] == swept["amount"] == refused["amount"] - swept["fee"]
        and swept["coinbaseExempt"] is True
        and swept["funding"] == refused["txid"],
        "case 03 refused ECDH-only & sweep invariants",
    )

    # Case 04: Mixed 1,120 B transaction interop (direct + opt-in Discovery PIR)
    quote, sent, bob_in, carol_in = groups[4]
    require(
        quote.get("feeOpened") is True
        and quote["outputs"] == sent["outputs"] == 3
        and quote["logical"] == sent["logical"] == 19
        and quote["ironwoodLogical"] == sent["ironwoodLogical"] == 18
        and quote["inputLogical"] == sent["inputLogical"] == 1
        and quote["marginal"] == sent["marginal"] == 5000
        and quote["fee"] == sent["fee"] == quote["logical"] * quote["marginal"]
        and sent["bytes"] == 1120
        and sent["variant"] == 2
        and bob_in["txid"] == carol_in["txid"] == sent["txid"]
        and bob_in["amount"] == quote["pq"]
        and carol_in["amount"] == quote["pirAmount"]
        and bob_in["pirRequests"] == 0
        and carol_in["discoveryRequests"] >= 1,
        "case 04 mixed 1,120 B interop invariants",
    )

    # Case 05: High-volume sync comparison (owner-isolated Bob & Carol results)
    burst, direct, direct_res, pir, pir_res = groups[5]
    require(
        burst["burstBlocks"] == 4
        and burst["burstActions"] == 12
        and direct["directFound"] == direct_res["directFound"] == 4
        and pir["pirFound"] == pir_res["pirFound"] == 4
        and direct_res["directRawBytes"] > 0
        and direct_res["directZstdBytes"] > 0
        and direct_res["directMs"] >= 1
        and pir_res["pirWireBytes"] > 0
        and pir_res["pirStreamBytes"] > 0
        and pir_res["pirTotalBytes"] == pir_res["pirWireBytes"] + pir_res["pirStreamBytes"]
        and pir_res["pirQueries"] >= 1
        and pir_res["pirMs"] >= 1,
        "case 05 sync comparison invariants",
    )
    return groups
