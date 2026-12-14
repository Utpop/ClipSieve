set -e
BIN='C:/cs-target/debug/clipsieve.exe'
D=/c/cs-corpus
mkdir -p "$D"; cd "$D"
export CLIPSIEVE_DATA_DIR="$D/data"
rm -rf "$D/data"; mkdir -p "$D/data"
ls *.mp4 | tr '\n' ' '
echo ""
echo "=== SCAN ==="
"$BIN" scan "$D" 2>&1 | tail -2
echo ""
echo "=== COMPARE ==="
"$BIN" compare 2>&1 | tail -2
echo "=== REPORT ==="
"$BIN" report 2>&1 | head -45
