"""Regression tests for the 5-case live `zakurad` PR #3029 gallery & verifier."""

import base64
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import urlencode

from evidence import LOGO_FILTER, NAMES, OWNERS, STAGES, check_qr, verify
from gallery import CASES, download_name
from package_gallery import CAPTIONS, captions, timestamp
from record import begin, check_clipboard, share_and_check, wait_for_assets
from serve import load_site
from share_probe import DESKTOP, digest_public_qr, install_share_probe


def _sample_uri():
    ek = bytes(range(256)) * 4 + bytes(range(160))
    assert len(ek) == 1184
    b64 = base64.urlsafe_b64encode(ek).rstrip(b"=").decode("ascii")
    return f"zcash:uregtest1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq?req-pqek={b64}"


def _sample_rows():
    uri = _sample_uri()
    uri_sha = hashlib.sha256(uri.encode("ascii")).hexdigest()
    tx = "a" * 64
    tx2 = "b" * 64
    tx3 = "c" * 64
    block_hash = "d" * 64
    t = 0.0
    rows = []

    def add(case, step, stage, owner, **extra):
        nonlocal t
        if step == 0:
            t = 0.0
        else:
            t += 4.0
        rows.append(
            {
                "case": case,
                "step": step,
                "stage": stage,
                "owner": owner,
                "last": step == len(STAGES[case].split()) - 1,
                "pointerParked": True,
                "tip": 120 + case,
                "time": t,
                **extra,
            }
        )

    # Case 01
    add(
        1, 0, "request", "bob",
        balance=0, registered=0, pirRequests=0, registryHttp=0,
        keyBytes=1184, rawReceiverBytes=1228, rawReceiverUrParts=9, uriUrParts=13,
        qrSha256=uri_sha, clipboardVerified=True, shareVerified=True, copied=True,
    )
    add(1, 1, "paste", "alice", qrSha256=uri_sha, pirRequests=0, registryHttp=0)
    add(1, 2, "pay", "alice", variant=2, bytes=1088, fee=55000, logical=11, marginal=5000, amount=1000000, txid=tx, height=121)
    add(1, 3, "incoming", "bob", pirRequests=0, registryHttp=0, txid=tx, balance=1000000, amount=1000000, tipHash=block_hash)

    # Case 02
    add(2, 0, "backup", "morgan", balance=240000, txid=tx, height=122)
    add(2, 1, "wipe", "empty", erased=True)
    add(2, 2, "offline", "empty", amount=180000, txid=tx2, height=122)
    add(2, 3, "burst", "empty", amount=90000, txid=tx3, height=122)
    add(2, 4, "restoring", "empty")
    add(2, 5, "restore", "morgan", pirRequests=0, sentRecovered=1, receivedCount=4, receivedPayments=3, changeNotes=1, sentFee=50000, balance=510000)
    add(2, 6, "history", "morgan", notes=4, expectedNotes=4, balance=510000, tipHash=block_hash)

    # Case 03
    add(3, 0, "refusedNotice", "sam", refused=True, rejected=True, coinbaseExempt=True, balance=0, amount=300000, variant=0, txid=tx, detailsChecked=True)
    add(3, 1, "sweepReview", "sam", fee=50000, amount=250000)
    add(3, 2, "sweeping", "sam")
    add(3, 3, "swept", "sam", variant=2, bytes=1088, fee=50000, logical=10, marginal=5000, amount=250000, balance=250000, coinbaseExempt=True, txid=tx2, funding=tx, tipHash=block_hash)

    # Case 04
    add(4, 0, "quote", "alice", feeOpened=True, outputs=3, logical=19, ironwoodLogical=18, inputLogical=1, marginal=5000, fee=95000, pq=100000, pirAmount=50000)
    add(4, 1, "sendMixed", "alice", outputs=3, logical=19, ironwoodLogical=18, inputLogical=1, marginal=5000, fee=95000, bytes=1120, variant=2, txid=tx3)
    add(4, 2, "receivedDirect", "bob", txid=tx3, amount=100000, pirRequests=0)
    add(4, 3, "receivedPir", "carol", txid=tx3, amount=50000, discoveryRequests=1, tipHash=block_hash)

    # Case 05
    add(5, 0, "burstMine", "bob", burstBlocks=4, burstActions=12)
    add(5, 1, "syncDirect", "bob", directFound=4)
    add(5, 2, "directResult", "bob", directFound=4, directRawBytes=55129, directZstdBytes=25455, directMs=8)
    add(5, 3, "syncPir", "carol", pirFound=4)
    add(
        5, 4, "pirResult", "carol",
        pirFound=4, pirWireBytes=56280, pirStreamBytes=55129, pirTotalBytes=111409,
        pirQueries=1, pirMs=20, tipHash=block_hash,
    )
    return rows


class GalleryTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_missing_capture_tick_keeps_duration_and_clock(self):
        source = [
            "ffmpeg", "-v", "error", "-f", "lavfi",
            "-i", "testsrc2=s=160x90:r=30:d=2,select='not(eq(n,15))'",
        ]
        with tempfile.TemporaryDirectory() as folder, patch("record.capture", return_value=source):
            output = Path(folder) / "clock.mp4"
            with begin(output) as encoder:
                self.assertEqual(encoder.wait(timeout=15), 0)
            info = subprocess.check_output(
                ["ffprobe", "-v", "error", "-of", "json", "-show_entries", "stream=avg_frame_rate,nb_frames,duration", output],
                timeout=15,
            )
        (stream,) = json.loads(info)["streams"]
        self.assertEqual(stream["avg_frame_rate"], "30/1")
        self.assertEqual(int(stream["nb_frames"]), 60)

    def test_five_cases_match_owners_stages_and_copy(self):
        self.assertEqual(len(STAGES), len(NAMES))
        self.assertEqual(len(STAGES), 5)
        self.assertEqual(sum(len(s.split()) for s in STAGES.values()), 24)
        self.assertEqual(STAGES.keys(), CASES.keys())
        self.assertEqual(STAGES.keys(), CAPTIONS.keys())
        source = Path(__file__).resolve().parents[3] / "lib/src/features/nu9/copy.json"
        strings = json.loads(source.read_text())
        for case, key in enumerate(["direct", "restore", "refused", "mixed", "syncCompare"], 1):
            title, _, poster, labels = CASES[case]
            stages = STAGES[case].split()
            self.assertEqual(strings[key]["en"], title)
            self.assertEqual(len(OWNERS[case].split()), len(stages))
            self.assertIn(poster, stages)
            self.assertEqual(len(labels.split("|")), len(stages))
            self.assertEqual(len(CAPTIONS[case]), len(stages))
            self.assertRegex(download_name(case, title), rf"^{case:02}-[a-z0-9-]+\.mp4$")

    def test_verify_accepts_valid_five_case_run_and_rejects_tampering(self):
        rows = _sample_rows()
        groups = verify(rows)
        self.assertEqual(len(groups), 5)

        # Negative checks
        bad = _sample_rows()
        bad[0]["pirRequests"] = 1
        with self.assertRaises(ValueError):
            verify(bad)

        bad = _sample_rows()
        bad[11]["balance"] = 300000  # refused ECDH-only must NOT enter spendable balance
        with self.assertRaises(ValueError):
            verify(bad)

        bad = _sample_rows()
        bad[11]["coinbaseExempt"] = False
        with self.assertRaises(ValueError):
            verify(bad)

        bad = _sample_rows()
        bad[17]["pirRequests"] = 1  # Bob in Case 04 must stay zero-PIR
        with self.assertRaises(ValueError):
            verify(bad)

        bad = _sample_rows()
        bad[15]["fee"] = 10000  # Mixed 1,120 B 3-output fee must be 18,000 zat
        with self.assertRaises(ValueError):
            verify(bad)

    def test_check_qr_validates_hybrid_request_uri(self):
        uri = _sample_uri()
        check_qr(uri.encode("ascii"), {"stage": "request", "keyBytes": 1184})
        with self.assertRaises(ValueError):
            check_qr(b"zcash:uregtest1qqq?req-pqek=short", {"stage": "request", "keyBytes": 1184})

    def test_static_server_accepts_five_case_manifest(self):
        with tempfile.TemporaryDirectory() as work:
            site = Path(work).resolve()
            (site / "keyframes").mkdir()

            def asset(name):
                data = name.encode()
                (site / name).write_bytes(data)
                return {"file": name, "sha256": hashlib.sha256(data).hexdigest()}

            for name in ("index.html", "gallery.js", "gallery.css", "evidence.json"):
                asset(name)
            cases = []
            for n, stages in STAGES.items():
                stills = [asset(f"keyframes/{n:02}-{step}.webp") for step in stages.split()]
                cases.append({**asset(f"{n:02}-test.mp4"), "number": n, "stills": stills})
            manifest = site / "verification.json"
            manifest.write_text(json.dumps({"cases": cases}))
            files = load_site(site)
            self.assertNotIn("/evidence.json", files)
            self.assertEqual(len(files), 1 + 4 + 5 + 24)

    @patch("record.click")
    def test_share_requires_fresh_matching_receipt(self, press):
        with tempfile.TemporaryDirectory() as work:
            receipt = Path(work) / "share"
            event = {"case": 1, "stage": "request", "share": [900, 810], "qrSha256": "b" * 64, "clipboardVerified": True}
            press.side_effect = lambda _: receipt.write_text(event["qrSha256"])
            share_and_check(event, receipt)
            self.assertTrue(event["shareVerified"])
            self.assertFalse(receipt.exists())

    def test_share_probe_and_clipboard_checks(self):
        uri = _sample_uri()
        url = "mailto:?" + urlencode({"body": uri})
        self.assertEqual(digest_public_qr(url), hashlib.sha256(uri.encode()).hexdigest())
        with patch("record.subprocess.check_output", return_value=uri.encode()):
            ev = {"stage": "request", "keyBytes": 1184, "qrSha256": hashlib.sha256(uri.encode()).hexdigest()}
            check_clipboard(ev)
            self.assertTrue(ev["clipboardVerified"])

    @patch("share_probe.subprocess.run")
    @patch("share_probe.subprocess.check_output")
    def test_share_probe_refuses_another_mail_client(self, handlers, update):
        with tempfile.TemporaryDirectory() as work:
            handlers.return_value = f"Default: {DESKTOP}\n  {DESKTOP}\n  another.desktop\n"
            env = {"TMPDIR": work}
            with self.assertRaisesRegex(RuntimeError, "not isolated"):
                install_share_probe(env)
            update.assert_called_once()

    @patch.dict(os.environ, DISPLAY=":99")
    @patch("record.subprocess.run")
    @patch("record.time.sleep")
    def test_waits_for_first_complete_frame(self, sleep, run):
        run.side_effect = [
            subprocess.CompletedProcess([], 0, stderr=b"frame:0 pblack:100"),
            subprocess.CompletedProcess([], 0, stderr=b"frame=1"),
        ]
        wait_for_assets()
        sleep.assert_called_once()
        self.assertIn(LOGO_FILTER, run.call_args_list[0].args[0])

    def test_captions_and_timestamps_fit_all_five_cases(self):
        self.assertEqual(timestamp(6550), "00:01:05,500")
        events = _sample_rows()
        cases = [
            {
                "number": n,
                "frames": 900,
                "stills": [{"time": e["time"]} for e in events if e["case"] == n],
            }
            for n in range(1, 6)
        ]
        srt, ass = captions(cases)
        self.assertEqual(srt.count(" --> "), 24)
        self.assertEqual(ass.count("Dialogue: 0,"), 24)


if __name__ == "__main__":
    unittest.main()
