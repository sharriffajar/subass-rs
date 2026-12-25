#!/usr/bin/env bash
set -euo pipefail

echo "=== GPU ==="
nvidia-smi --query-gpu=name,driver_version --format=csv,noheader

if ! command -v cargo >/dev/null 2>&1; then
  echo "=== Installing Rust (minimal) ==="
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
fi
export PATH="$HOME/.cargo/bin:$PATH"

# Google Colab CUDA images omit libvulkan1 and nvidia_icd.json and store driver libs in /usr/lib64-nvidia.
if [[ -d /usr/lib64-nvidia ]]; then
  export LD_LIBRARY_PATH="/usr/lib64-nvidia:${LD_LIBRARY_PATH:-}"
fi
if ! ldconfig -p 2>/dev/null | grep -q 'libvulkan\.so\.1'; then
  echo "=== Installing libvulkan1 ==="
  apt-get update -qq && apt-get install -y -qq libvulkan1 >/dev/null
fi
if [[ ! -f /etc/vulkan/icd.d/nvidia_icd.json ]] && [[ ! -f /usr/share/vulkan/icd.d/nvidia_icd.json ]]; then
  if [[ -f /usr/lib64-nvidia/libEGL_nvidia.so.0 ]]; then
    echo "=== Creating /etc/vulkan/icd.d/nvidia_icd.json ==="
    mkdir -p /etc/vulkan/icd.d
    cat > /etc/vulkan/icd.d/nvidia_icd.json <<'EOF'
{
    "file_format_version": "1.0.0",
    "ICD": {
        "library_path": "/usr/lib64-nvidia/libEGL_nvidia.so.0",
        "api_version": "1.4.0"
    }
}
EOF
  fi
fi

export WGPU_BACKEND=vulkan
if [[ -f /etc/vulkan/icd.d/nvidia_icd.json ]]; then
  export VK_ICD_FILENAMES="/etc/vulkan/icd.d/nvidia_icd.json"
fi

echo "=== cargo test -p subrs-gpu --release ==="
cargo test -p subrs-gpu --release -- --nocapture

echo "=== vector_bench (uncached) ==="
cargo run -p subrs-gpu --release --example vector_bench

echo "=== vector_bench (cached) ==="
cargo run -p subrs-gpu --release --example vector_bench -- --cached
