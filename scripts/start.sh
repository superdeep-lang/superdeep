#!/bin/sh
# Run from the unpacked Superdeep kit. All outputs stay in a new folder.
set -eu
umask 077
kit=$(CDPATH='' cd "$(dirname "$0")" && pwd)
usage() { echo "Usage: sh start.sh game|tool|app [new-folder] [codex|claude|antigravity|grok|grok-cli|opencode|generic]" >&2; exit 2; }
case "$#" in 1|2|3) ;; *) usage ;; esac
case "$1" in game|tool|app) mode=$1 ;; *) usage ;; esac
dest=${2:-my-$mode}
case "$dest" in ''|-*|*/*|.|..) usage ;; esac
case "${3:-generic}" in
    claude) skills=.claude ;;
    grok-cli) skills=.grok ;;
    generic|codex|antigravity|grok|opencode) skills=.agents ;;
    *) usage ;;
esac
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) hash='shasum -a 256' ;;
    Linux-x86_64) hash=sha256sum ;;
    *) echo 'This platform is not supported.' >&2; exit 1 ;;
esac
(cd "$kit" && $hash -c SHA256SUMS >/dev/null) || { echo 'Incomplete kit or checksum mismatch.' >&2; exit 1; }
[ "$(cat "$kit/HOST")" = "$(uname -s)-$(uname -m)" ] || { echo 'Use the kit for this platform.' >&2; exit 1; }
export PATH="$kit/bin:$PATH"
if [ "$mode" = game ]; then deep doctor --game; else deep doctor; fi
mkdir "$dest" || { echo 'Choose a fresh project folder.' >&2; exit 1; }
case "$mode" in
    game) deep init "$dest" --game ;;
    tool) deep init "$dest" --agent ;;
    app) deep init "$dest" ;;
esac
cd "$dest"
mkdir -p "$skills/skills/superdeep"
cp "$kit/skills/superdeep/SKILL.md" "$skills/skills/superdeep/"
if [ "$mode" = app ]; then
    cp "$kit/skills/superdeep/SKILL.md" AGENTS.md
    deep check main.sd --json
    deep test main.sd --release --json
    deep run main.sd --release
    printf 'Edit %s/main.sd and run deep run main.sd in the new folder.\n' "$dest"
elif [ "$mode" = game ]; then
    deep game
    printf 'Open %s/play.html. Tap or press Space to switch lanes.\n' "$dest"
else
    deep tools --check
    deep check main.sd --json
    deep verify main.sd --json --min-proofs 1 > proof.json
    deep test main.sd --release --json
    deep build main.sd --release -o tool
    ./tool quota --requested 125 --json
    printf 'Try ./%s/tool schema quota\n' "$dest"
fi
