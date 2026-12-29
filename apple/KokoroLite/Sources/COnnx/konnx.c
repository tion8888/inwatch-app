#include "konnx.h"
#include <onnxruntime/onnxruntime_c_api.h>
#include <stdlib.h>
#include <string.h>

struct Konnx {
    const OrtApi *api;
    OrtEnv *env;
    OrtSession *session;
    OrtMemoryInfo *memory;
    OrtRunOptions *run;
};

/// 1 if it worked, and otherwise tells why.
static int ok(const OrtApi *a, OrtStatus *s, char *why, size_t size) {
    if (!s) return 1;
    strlcpy(why, a->GetErrorMessage(s), size);
    a->ReleaseStatus(s);
    return 0;
}
#define TRY(call) if (!ok(a, (call), why, size)) goto end

Konnx *konnx_open(const char *path, int threads, char *why, size_t size) {
    const OrtApi *a = OrtGetApiBase()->GetApi(ORT_API_VERSION);
    if (!a) { strlcpy(why, "ONNX Runtime has another version.", size); return NULL; }
    Konnx *k = calloc(1, sizeof *k);
    OrtSessionOptions *o = NULL;
    int done = 0;
    k->api = a;
    TRY(a->CreateEnv(ORT_LOGGING_LEVEL_ERROR, "InWatch", &k->env));
    TRY(a->CreateSessionOptions(&o));
    TRY(a->SetIntraOpNumThreads(o, threads));
    // Waiting threads sleep, which saves the battery. Every phrase has another length, so no plan is kept for the memory.
    TRY(a->AddSessionConfigEntry(o, "session.intra_op.allow_spinning", "0"));
    TRY(a->DisableMemPattern(o));
    TRY(a->CreateSession(k->env, path, o, &k->session));
    TRY(a->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &k->memory));
    TRY(a->CreateRunOptions(&k->run));
    // Gives the memory back after each phrase.
    TRY(a->AddRunConfigEntry(k->run, "memory.enable_memory_arena_shrinkage", "cpu:0"));
    done = 1;
end:
    if (o) a->ReleaseSessionOptions(o);
    if (!done) { konnx_close(k); return NULL; }
    return k;
}

/// The numbers of a tensor, copied.
static float *copy(const OrtApi *a, OrtValue *v, size_t *count, char *why, size_t size) {
    OrtTensorTypeAndShapeInfo *shape = NULL;
    float *from = NULL, *to = NULL;
    TRY(a->GetTensorTypeAndShape(v, &shape));
    TRY(a->GetTensorShapeElementCount(shape, count));
    TRY(a->GetTensorMutableData(v, (void **)&from));
    to = malloc(*count * sizeof *to + 1);
    memcpy(to, from, *count * sizeof *to);
end:
    if (shape) a->ReleaseTensorTypeAndShapeInfo(shape);
    return to;
}

int konnx_speak(Konnx *k, const int64_t *ids, size_t count, const float *style, KonnxSound *out, char *why, size_t size) {
    const OrtApi *a = k->api;
    const char *in[] = {"input_ids", "style", "speed"}, *names[] = {"waveform", "durations"};
    const int64_t s0[] = {1, (int64_t)count}, s1[] = {1, 256}, s2[] = {1};
    float speed = 1;
    OrtValue *v[3] = {0}, *r[2] = {0};
    size_t n = 0;
    int done = 0;
    *out = (KonnxSound){0};
    TRY(a->CreateTensorWithDataAsOrtValue(k->memory, (void *)ids, count * sizeof *ids, s0, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &v[0]));
    TRY(a->CreateTensorWithDataAsOrtValue(k->memory, (void *)style, 256 * sizeof *style, s1, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &v[1]));
    TRY(a->CreateTensorWithDataAsOrtValue(k->memory, &speed, sizeof speed, s2, 1, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &v[2]));
    TRY(a->Run(k->session, k->run, in, (const OrtValue *const *)v, 3, names, 2, r));
    out->samples = copy(a, r[0], &out->count, why, size);
    out->lengths = copy(a, r[1], &n, why, size);
    done = out->samples && out->lengths && n == count;
    if (!done && out->lengths) strlcpy(why, "The voice answered in another form.", size);
end:
    for (int i = 0; i < 3; i++) if (v[i]) a->ReleaseValue(v[i]);
    for (int i = 0; i < 2; i++) if (r[i]) a->ReleaseValue(r[i]);
    if (!done) { konnx_free(*out); *out = (KonnxSound){0}; }
    return done;
}

void konnx_free(KonnxSound s) { free(s.samples); free(s.lengths); }

void konnx_close(Konnx *k) {
    if (!k) return;
    if (k->run) k->api->ReleaseRunOptions(k->run);
    if (k->memory) k->api->ReleaseMemoryInfo(k->memory);
    if (k->session) k->api->ReleaseSession(k->session);
    if (k->env) k->api->ReleaseEnv(k->env);
    free(k);
}
