set -e
export CARGO_TARGET_DIR=/c/cs-target
BIN=/c/cs-target/debug/clipsieve.exe
mkdir -p /c/cs-testdata
cd /c/cs-testdata
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "testsrc2=size=640x360:rate=25:duration=120" -f lavfi -i "sine=frequency=440:duration=120" -c:v libx264 -preset ultrafast -crf 30 -c:a aac -shortest base.mp4
"$BIN" probe base.mp4
echo "--- scan ---"
"$BIN" --config /c/cs-testdata/cfg.toml scan /c/cs-testdata 2>&1 | tail -5
echo "--- compare ---"
"$BIN" --config /c/cs-testdata/cfg.toml compare 2>&1 | tail -5
echo "--- report ---"
"$BIN" --config /c/cs-testdata/cfg.toml report 2>&1 | tail -20
