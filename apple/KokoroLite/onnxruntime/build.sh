#!/bin/sh
# Builds ONNX Runtime (MIT) from Microsoft's source, for the natural voice on the iPhone. Does nothing if it is there.
# Only for the processor, so Core ML is not even in it, and only with what the voice calculates (ops.config).
# By itself, ONNX Runtime reports its use to Microsoft since about 1.32. That is left out, and checked below.
# Microsoft's last package for Apple is 1.24.2, which is three times slower with this voice. Needs Xcode and uv.
set -e
cd "$(dirname "$0")"
version=1.32.0 commit=fab30a46491a40f5e4c968b80e8a59acbbb91b53
mark="$version $(cat ops.config settings.json | shasum -a 256 | cut -c1-16)"
[ "$(cat build/mark 2>/dev/null)" != "$mark" ] || exit 0
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
work="${ONNXRUNTIME_WORK:-$PWD/build/work}"
mkdir -p "$work" build
if [ ! -d "$work/source" ]; then git clone -q --depth 1 --branch v$version https://github.com/microsoft/onnxruntime.git "$work/source"; fi
[ "$(git -C "$work/source" rev-parse HEAD)" = $commit ] || { echo "The source of ONNX Runtime is not the expected one." >&2; exit 1; }
[ -d "$work/tools" ] || uv venv -q "$work/tools" --python 3.12
uv pip install -q --python "$work/tools/bin/python" cmake==3.31.6 ninja numpy packaging onnx==1.19.0 flatbuffers
export PATH="$work/tools/bin:$PATH"
nice python "$work/source/tools/ci_build/github/apple/build_apple_framework.py" --config MinSizeRel --build_dir "$work/out" --include_ops_by_config "$PWD/ops.config" "$PWD/settings.json" > "$work/log" 2>&1 || { tail -40 "$work/log" >&2; exit 1; }
for b in "$work"/out/framework_out/onnxruntime.xcframework/*/onnxruntime.framework/onnxruntime; do
    if grep -qaE 'events\.data\.microsoft|OneCollector|MLModel|BNNSGraph' "$b"; then echo "ONNX Runtime was built with parts that InWatch must not have: $b" >&2; exit 1; fi
done
rm -rf build/onnxruntime.xcframework
cp -R "$work/out/framework_out/onnxruntime.xcframework" build/
cp "$work/source/LICENSE" "$work/source/ThirdPartyNotices.txt" build/
# The app shows these, so they have to be those of this version.
mkdir -p ../Sources/KokoroLite/Notices
cp build/LICENSE "../Sources/KokoroLite/Notices/ONNX Runtime.txt"
cp build/ThirdPartyNotices.txt "../Sources/KokoroLite/Notices/Parts of ONNX Runtime.txt"
echo "$mark" > build/mark
# Several GB.
[ -n "$ONNXRUNTIME_WORK" ] || rm -rf "$work"
