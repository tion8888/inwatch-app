#pragma once
#include <stddef.h>
#include <stdint.h>

/// The little of ONNX Runtime that Kokoro needs. It runs on the processor only, with the runtime's own code.
/// Core ML, which can end the whole app on an iPhone, is never asked for.
typedef struct Konnx Konnx;
typedef struct {
    float *samples;
    size_t count;
    /// How long each sound lasts, one for each id.
    float *lengths;
} KonnxSound;

/// Null if it did not work, with the reason in `why`, which holds `size` bytes.
Konnx *konnx_open(const char *path, int threads, char *why, size_t size);
/// 1 if it worked. `style` has 256 numbers. Give the sound to `konnx_free`.
int konnx_speak(Konnx *k, const int64_t *ids, size_t count, const float *style, KonnxSound *out, char *why, size_t size);
void konnx_free(KonnxSound s);
void konnx_close(Konnx *k);
