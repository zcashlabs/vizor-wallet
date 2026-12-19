"""Verify one live `zakurad` PR #3029 recording run and build a static gallery."""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
from html import escape
from pathlib import Path

from evidence import LOGO_FILTER, QR_STAGES, require, stem, verify
from qr_video import verify_code

HERE = Path(__file__).resolve().parent
CASES = {
    1: (
        "Direct hybrid payment",
        "Bob shares an animated full-key hybrid payment request with zero registration and zero PIR server. Alice verifies the ML-KEM-768 key locally, pays 0.01 TAZ on zakurad PR #3029 with strict 1,088-byte delivery, and Bob credits directly via HTTP streaming.",
        "request",
        "Animated request|Review|Sent|Received",
    ),
    2: (
        "Restore from a backup",
        "Morgan wipes the local wallet while offline payments arrive on chain. Restoring from the secret passphrase alone with zero PIR server recovers received notes via decapsulation and sent notes/memos via ovk_hybrid.",
        "history",
        "Backup|Deleted|Arrival 1|Arrival 2|Restoring|Recovered|Activity",
    ),
    3: (
        "Protect against downgrade payments",
        "A legacy sender sends an ECDH-only (4, 0) payment to Sam’s hybrid address. Vizor detects it statelessly, holds it outside the spendable balance with a neutral-shield warning, and sweeps it to a hybrid (4, 2) note. Coinbase exemption is verified by re-scanning the same action with is_coinbase = true.",
        "refusedNotice",
        "Held payment|Review move|Moving|Protected",
    ),
    4: (
        "One payment, two wallet styles",
        "A single zakurad PR #3029 transaction with 1,120-byte delivery pays Bob (pure non-PIR direct wallet) and Carol (opt-in Discovery PIR wallet) together. ZIP 317 charges 18 Ironwood logical actions (3 × 6) plus 1 funding input (19 total = 0.00095 TAZ at 5,000 zat/action).",
        "quote",
        "Review|Sent|Bob received|Carol received",
    ),
    5: (
        "Compare wallet sync methods",
        "Four mined zakurad blocks carrying 12 Ironwood (4, 2) 1,120-byte actions are synced by Bob (direct HTTP streaming, raw and zstd) and Carol (opt-in Native P8 Discovery PIR plus full-block follow-up fetch for trial decryption) on identical blocks. Each wallet sees only its own result and metrics.",
        "pirResult",
        "Idle|Direct sync|Bob received|Lookup sync|Carol received",
    ),
}


def run(*args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, timeout=100).stdout


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inspect_video(path):
    raw = run(
        "ffprobe",
        "-v",
        "error",
        "-show_entries",
        "stream=codec_name,codec_type,width,height,pix_fmt,nb_frames,duration,avg_frame_rate",
        "-of",
        "json",
        path,
    )
    (stream,) = json.loads(raw)["streams"]
    require(
        stream["codec_type"] == "video"
        and stream["codec_name"] == "h264"
        and stream["pix_fmt"] == "yuv420p",
        f"{path.name} codec",
    )
    require(
        (stream["width"], stream["height"], stream["avg_frame_rate"]) == (1620, 1080, "30/1"),
        f"{path.name} dimensions",
    )
    frames, duration = int(stream["nb_frames"]), float(stream["duration"])
    require(duration > 3 and abs(frames - duration * 30) < 1, f"{path.name} frame count")
    with path.open("rb") as stream:
        while True:
            header = stream.read(8)
            require(len(header) == 8, "moov atom missing")
            if header[4:] == b"moov":
                break
            require(header[4:] != b"mdat", f"{path.name} missing faststart")
            size = int.from_bytes(header[:4], "big")
            require(size >= 8, "invalid MP4 atom")
            stream.seek(size - 8, 1)
    decode = subprocess.run(
        [
            "ffmpeg",
            "-hide_banner",
            "-nostats",
            "-xerror",
            "-threads",
            "4",
            "-i",
            path,
            "-vf",
            f"blackdetect=d=0.03:pic_th=0.98:pix_th=0.06,{LOGO_FILTER}",
            "-f",
            "null",
            "-",
        ],
        stderr=subprocess.PIPE,
        check=True,
        timeout=100,
    )
    require(b"black_start:" not in decode.stderr, f"black frames in {path.name}")
    require(b"pblack:" not in decode.stderr, f"missing Vizor logo in {path.name}")
    require(
        re.search(rb"frame=\s*" + str(frames).encode() + rb"\s", decode.stderr),
        "incomplete video decode",
    )
    return {
        "file": path.name,
        "frames": frames,
        "seconds": round(duration, 3),
        "sha256": digest(path),
        "bytes": path.stat().st_size,
    }


def keyframe(video, image, event, until):
    # Capture spinner states later in their rotation so the arc is clearly visible (N3).
    offset = 1.65 if event["stage"] in ("restoring", "sweeping", "syncDirect", "syncPir") else 1.0
    run(
        "ffmpeg",
        "-nostdin",
        "-v",
        "error",
        "-ss",
        str(event["time"] + offset),
        "-threads",
        "4",
        "-i",
        video,
        "-frames:v",
        "1",
        "-c:v",
        "libwebp",
        "-lossless",
        "1",
        "-pix_fmt",
        "bgra",
        image,
    )
    require(image.stat().st_size > 8000, f"empty still {image.name}")
    if event["stage"] in QR_STAGES:
        decoded = run("zbarimg", "--set", "qrcode.binary=1", "--raw", "--nodbus", "-q", image)
        require(decoded.endswith(b"\n"), f"undecodable poster {image.name}")
        return verify_code(video, event, decoded[:-1], until)


def measurements(number, events):
    steps = {event["stage"]: event for event in events}
    last = events[-1]

    def amount(value):
        whole, fraction = divmod(value, 100_000_000)
        return f"{whole:,}.{fraction:08}".rstrip("0").rstrip(".") + " TAZ"

    match number:
        case 1:
            req = steps["request"]
            return {
                "ML-KEM-768 ek": f"{req['keyBytes']:,} B",
                "Raw hybrid receiver": f"{req['rawReceiverBytes']:,} B ({req['rawReceiverUrParts']} UR parts)",
                "Payment request URI": f"{req['uriBytes']:,} B ({req['uriUrParts']} UR parts)",
                "Bech32m (mainnet / regtest)": f"{req['bech32mChars']:,} / {req['bech32mRegtestChars']:,} chars",
                "Delivery entry": f"{steps['pay']['bytes']:,} B (strict)",
                "Fee paid": amount(steps["pay"]["fee"]),
                "PIR / directory requests": steps["incoming"]["pirRequests"],
                "Stream bytes (raw / zstd)": f"{last['rawWireBytes']:,} / {last['zstdWireBytes']:,} B",
            }
        case 2:
            r = steps["restore"]
            return {
                "PIR requests during restore": last["pirRequests"],
                "Received notes recovered": f"{r['receivedPayments']} payments + {r['changeNotes']} change note",
                "Sent notes recovered (ovk_hybrid)": r["sentRecovered"],
                "Recovered balance": amount(last["balance"]),
                "Stream bytes (raw / zstd)": f"{r['rawWireBytes']:,} / {r['zstdWireBytes']:,} B",
            }
        case 3:
            return {
                "Spendable balance while refused": amount(steps["refusedNotice"]["balance"]),
                "Held ECDH-only amount": amount(steps["refusedNotice"]["amount"]),
                "Shielded coinbase exemption": "Verified" if last["coinbaseExempt"] else "Failed",
                "Sweep fee (1,088 B)": amount(last["fee"]),
                "Protected spendable balance": amount(last["balance"]),
            }
        case 4:
            s = steps["sendMixed"]
            return {
                "Delivery layout": f"{s['bytes']:,} B (interop)",
                "Bob credit (direct, 0 PIR)": amount(steps["receivedDirect"]["amount"]),
                "Carol credit (opt-in PIR)": amount(steps["receivedPir"]["amount"]),
                "Logical actions / fee": f"{s['logical']} ({amount(s['fee'])})",
                "Bob PIR requests": steps["receivedDirect"]["pirRequests"],
                "Carol PIR queries": steps["receivedPir"]["discoveryRequests"],
            }
        case 5:
            d = steps["directResult"]
            p = steps["pirResult"]
            return {
                "Burst blocks / txs / actions": f"{steps['burstMine']['burstBlocks']} / {steps['burstMine']['burstTxs']} / {steps['burstMine']['burstActions']}",
                "Direct stream (raw JSON)": f"{d['directRawBytes']:,} B ({d['directMs']} ms)",
                "Direct stream (zstd lvl 3)": f"{d['directZstdBytes']:,} B",
                "Discovery PIR (Native P8)": f"{p['pirWireBytes']:,} B ({p['pirQueries']} query)",
                "PIR follow-up block fetch": f"{p['pirStreamBytes']:,} B (raw JSON)",
                "Discovery PIR total (wire)": f"{p['pirTotalBytes']:,} B ({p['pirMs']} ms)",
                "Bob / Carol notes found": f"{d['directFound']} / {p['pirFound']}",
            }
        case _:
            raise ValueError("Unknown case")


def download_name(number, title, step=None):
    slug = re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")
    if step is None:
        return f"{number:02}-{slug}.mp4"
    return f"{number:02}-{step:02}-{slug}.webp"


def card(case):
    n = case["number"]
    title, summary, _, _ = CASES[n]
    thumbs = " ".join(
        f'<a class="thumb" href="{frame["file"]}" data-time="{frame["time"]:.3f}" '
        f'data-filename="{download_name(n, frame["label"], step)}" '
        f'target="_blank" rel="noopener">{escape(frame["label"])}</a>'
        for step, frame in enumerate(case["stills"], 1)
    )
    readings = "".join(
        f"<dt>{escape(label)}</dt><dd>{escape(str(value))}</dd>"
        for label, value in case["measurements"].items()
    )
    codes = ""
    for code in case["codes"]:
        caption = "Reassembled request URI"
        codes += (
            f"<p>{code['parts']} parts · {code['meanIntervalMs']:g} ms per part · "
            f"{code['cyclesVerified']} verified cycles · "
            f"{code['framesChecked']} video frames checked in {code['secondsChecked']:.2f} s<br>"
            f"QR version {code['version']}-{code['level']} · {code['pitch']} px per module · "
            f"{code['pattern']} px pattern · {code['quietModules']}-module quiet zone</p>"
            f"<div>{caption} SHA-256<code>{code['sha256']}</code></div>"
        )
    return f"""
    <article class="card" id="flow-{n:02}" aria-labelledby="heading-{n:02}">
      <div class="card-head">
        <span class="badge">Pass</span>
        <span class="length">{case["seconds"]:.1f} s</span>
        <a class="direct" href="{case["file"]}" target="_blank" rel="noopener">Open MP4 ↗</a>
        <a class="save" href="{case["file"]}" download="{download_name(n, title)}">Save MP4</a>
      </div>
      <h2 id="heading-{n:02}"><a href="#flow-{n:02}">{n:02}. {escape(title)}</a></h2>
      <p class="desc">{escape(summary)}</p>
      <video controls playsinline preload="none" width="1620" height="1080" aria-label="{escape(title)}"
          poster="{case["poster"]}">
        <source src="{case["file"]}" type="video/mp4">
        <a href="{case["file"]}">Download video</a>
      </video>
      <div class="thumbs" aria-label="Keyframes">{thumbs}</div>
      <details>
        <summary>Run details · block {case["height"]:,}</summary>
        <dl>{readings}</dl>
        {codes}
        <div>Block hash from zakurad<code>{case["block"]}</code></div>
        <div>MP4 SHA-256<code>{case["sha256"]}</code></div>
      </details>
    </article>"""


def render(source, dest):
    groups = verify(json.loads((source / "evidence.json").read_text()))
    dest.mkdir(mode=0o700, parents=True, exist_ok=False)
    (dest / "keyframes").mkdir()
    cases = []
    for number, events in groups.items():
        title, _, poster, names = CASES[number]
        video = source / (stem(number) + ".mp4")
        info = inspect_video(video)
        require(info["seconds"] > events[-1]["time"] + 1.8, f"{number} truncated end")
        shutil.copyfile(video, dest / video.name)
        stills = []
        codes = []
        stops = [e["time"] for e in events[1:]] + [info["frames"] / 30]
        for event, label, until in zip(events, names.split("|"), stops, strict=True):
            suffix = "" if event["stage"] == poster else "-" + event["stage"]
            name = f"keyframes/{stem(number)}{suffix}.webp"
            code = keyframe(video, dest / name, event, until)
            if code:
                codes.append(code)
            stills.append(
                {"file": name, "label": label, "time": event["time"], "sha256": digest(dest / name)}
            )
        require(
            len({frame["sha256"] for frame in stills}) == len(events),
            f"duplicate image in case {number}",
        )
        info.update(
            number=number,
            title=title,
            poster=f"keyframes/{stem(number)}.webp",
            stills=stills,
            codes=codes,
            height=events[-1]["tip"],
            block=events[-1]["tipHash"],
            measurements=measurements(number, events),
        )
        require((dest / info["poster"]).is_file(), "poster missing")
        cases.append(info)
        print(
            f"{number:02} PASS {info['seconds']:6.2f}s {info['frames']} frames, {len(stills)} verified stills",
            flush=True,
        )
    total = sum(item["seconds"] for item in cases)
    template = (HERE / "index.html.in").read_text()
    html = template.replace("{{cards}}", "".join(card(item) for item in cases))
    minutes, seconds = divmod(round(total), 60)
    html = html.replace("{{time}}", f"{minutes} min {seconds:02} s")
    html = html.replace("{{count}}", str(sum(len(item["stills"]) for item in cases)))
    html = html.replace("{{tip}}", f"{max(item['height'] for item in cases):,}")
    (dest / "index.html").write_text(html)
    for name in ("gallery.css", "gallery.js"):
        shutil.copyfile(HERE / name, dest / name)
    report = {
        "network": "Zakura PR #3029 regtest (NU8=1, NU9=1)",
        "activation": 1,
        "variant": 2,
        "video": "H.264 / yuv420p / 1620x1080 / 30 fps / faststart",
        "cases": cases,
    }
    (dest / "verification.json").write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="completed run.sh output")
    parser.add_argument("destination", type=Path, help="new directory for static assets")
    args = parser.parse_args()
    render(args.source, args.destination)
