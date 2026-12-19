#!/usr/bin/env bash
# Build the isolated Linux target and record the 5 live zakurad PR #3029 cases.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"

if [[ $# -lt 1 || $# -gt 2 || $1 == --help || (${2:-} != "" && $2 != --inspect) ]]; then
    echo "Usage: ZAKURA_DIR=/path/to/zakura-worktree HYBRID_BENCH_DIR=/path/to/ironwood-hybrid-bench IRONWOOD_PIR_DIR=/path/to/ironwood-pki-pir $0 NEW_DIRECTORY [--inspect]"
    echo "The verified gallery is in NEW_DIRECTORY/site and offline files are in NEW_DIRECTORY/offline."
    echo "--inspect saves PNGs instead of videos."
    if [[ ${1:-} == --help ]]; then exit 0; fi
    exit 2
fi
umask 077
out=$(realpath -m "$1")
if [[ -e "$out" ]]; then
    echo "Choose a new output directory" >&2
    exit 2
fi
shift
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../../.."

zakura_dir=$(realpath "${ZAKURA_DIR:-$HOME/dev/zcash/.worktrees/zakura-nu9-delivery}")
bench_dir=$(realpath "${HYBRID_BENCH_DIR:-$HOME/dev/zcash/ironwood-hybrid-bench}")
pir_dir=$(realpath "${IRONWOOD_PIR_DIR:-$HOME/dev/zcash/ironwood-pki-pir}")

zakurad_bin="$zakura_dir/target/release/zakurad"
if [[ ! -x "$zakurad_bin" ]]; then
    echo "Missing executable zakurad release binary at $zakurad_bin" >&2
    exit 1
fi
if [[ ! -f "$bench_dir/crates/hybrid-direct/src/lib.rs" || ! -f "$bench_dir/crates/zakura-pir-adapter/src/lib.rs" ]]; then
    echo "Missing ironwood-hybrid-bench crates in $bench_dir" >&2
    exit 1
fi
if [[ ! -f "$pir_dir/crates/discovery/src/lib.rs" ]]; then
    echo "Missing ironwood-pki-pir discovery crate in $pir_dir" >&2
    exit 1
fi

tools=(fvm cargo ffmpeg xvfb-run xdotool xclip dbus-run-session python3 gio update-desktop-database)
if [[ $# == 0 ]]; then tools+=(ffprobe zbarimg); fi
for cmd in "${tools[@]}"; do
    command -v "$cmd" >/dev/null || { echo "Missing $cmd" >&2; exit 1; }
done

mkdir -p build/nu9
for pair in "ironwood-hybrid-bench:$bench_dir" "ironwood-pki-pir:$pir_dir"; do
    name="${pair%%:*}"
    target="${pair#*:}"
    link="build/nu9/$name"
    if [[ ! -L "$link" && ! -e "$link" ]]; then ln -s "$target" "$link"; fi
    if [[ ! -L "$link" || $(realpath "$link") != "$target" ]]; then
        echo "Unexpected source at $link. Expected symlink to $target." >&2
        exit 1
    fi
done

cargo +1.97.1 build --manifest-path rust/nu9/Cargo.toml --target-dir build/nu9/target
fvm flutter pub get --enforce-lockfile
CMAKE_POLICY_VERSION_MINIMUM=3.5 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=12 \
    fvm flutter build linux --profile --no-pub -t lib/nu9_regtest.dart \
        --dart-define=VIZOR_NU9_RECORDING=true \
        --dart-define=ZCASH_DEFAULT_NETWORK=regtest \
        --dart-define=VIZOR_PAYMENT_LINK_REGTEST_ENABLED=true \
        --dart-define=VIZOR_DEEPLINK_BASE_URL=https://example.invalid \
        --dart-define=ZCASH_REGTEST_IRONWOOD_ACTIVATION_HEIGHT=1
install -Dm755 build/nu9/target/debug/vizor-nu9 build/linux/x64/profile/bundle/libexec/vizor-nu9
install -Dm644 lib/src/features/nu9/copy.json build/linux/x64/profile/bundle/libexec/nu9.json
unset WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE
export XDG_CURRENT_DESKTOP=X11 GTK_USE_PORTAL=0 RAYON_NUM_THREADS=10 GDK_BACKEND=x11
export LIBGL_ALWAYS_SOFTWARE=1 GDK_SCALE=1 NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost
export LC_ALL=C.UTF-8
xvfb-run -a -s '-screen 0 1620x1080x24 -nolisten tcp -noreset' \
    dbus-run-session -- python3 -Bu "$here/record.py" --zakurad "$zakurad_bin" --output "$out" "$@"
if [[ $# == 0 ]]; then
    python3 -Bu "$here/gallery.py" "$out" "$out/site"
    printf 'Verified static gallery in %s/site\n' "$out"
    python3 -Bu "$here/package_gallery.py" "$out/site" "$out/offline"
fi
