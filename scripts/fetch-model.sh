#!/usr/bin/env bash
# Fetches the DINOv2-small ONNX model that the AI sub-clip pass needs.
#
# The pipeline works without this model: audio matching alone covers clips that
# still carry their soundtrack. The embedding pass finds an excerpt whose audio
# was removed or replaced, so the model turns on the last missing capability.
set -euo pipefail

DEST="${1:-}"
if [ -z "$DEST" ]; then
  if [ -n "${CLIPSIEVE_DATA_DIR:-}" ]; then
    DEST="$CLIPSIEVE_DATA_DIR/ai"
  else
    DEST="$LOCALAPPDATA/ClipSieve/ai"
  fi
fi
mkdir -p "$DEST"
MODEL="$DEST/dinov2-small-int8.onnx"

if [ -f "$MODEL" ]; then
  echo "model already present: $MODEL"
  exit 0
fi

# Candidate sources, tried in order. Any exporter that emits a 384 dimensional
# DINOv2-small vision encoder with a [batch, 3, 224, 224] float input works.
URLS=(
  "https://huggingface.co/onnx-community/dinov2-small/resolve/main/onnx/model.onnx"
  "https://huggingface.co/Xenova/dinov2-small/resolve/main/onnx/model.onnx"
)

for url in "${URLS[@]}"; do
  echo "trying $url"
  if curl -fL --retry 3 --connect-timeout 20 -o "$MODEL.part" "$url"; then
    mv "$MODEL.part" "$MODEL"
    echo "saved $MODEL"
    exit 0
  fi
  rm -f "$MODEL.part"
done

cat >&2 <<'EOF'
could not download the model from any known mirror.

Manual options:
  1. download dinov2-small from the ONNX model zoo or Hugging Face by hand and
     place it at the path printed above;
  2. export it yourself with torch.onnx.export from facebook/dinov2-small,
     naming the input pixel_values and using a 1x3x224x224 float tensor;
  3. then set ai.model_path in the configuration to the file you produced.

The audio pass does not need any of this.
EOF
exit 1
