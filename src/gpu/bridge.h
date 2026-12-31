// Resources use the same reference-counted ownership ABI as std.thread.
// The native layer owns memory and driver commands only. CPU kernels live
// in std/gpu.sd. The input/output ABI is three buffers of four-byte words.
typedef struct {
  uint32_t count, op, cols, inner;
  float scale, bias, quadratic;
  uint32_t mask;
} Params;
_Static_assert(sizeof(Params) == 32, "shader argument layout");
#ifdef __APPLE__
#include "metal.h"
#define GPU_BACKEND 1
#else
#include "vulkan.h"
#define GPU_BACKEND 2
#endif
typedef struct {
  Handle h;
  Native native;
  char name[256];
  I backend;
  bool hardware;
} Gpu;
typedef struct {
  Handle h;
  Gpu *owner;
  Storage storage;
  I count;
} GpuBuffer;
typedef struct {
  Handle h;
  Gpu *owner;
  Pipeline pipeline;
  bool custom;
} GpuKernel;
static void destroy_gpu(void *ptr) {
  Gpu *g = ptr;
  if (g->backend)
    release_native(&g->native);
}
Gpu *sd31_gpu_open(I requested) {
  if (requested != -1 && requested != 0 && requested != GPU_BACKEND)
    return NULL;
  Gpu *g = handle(sizeof *g, destroy_gpu);
  if (requested != 0) {
    g->backend = GPU_BACKEND;
    if (create_native(&g->native, g->name, &g->hardware)) {
      if (requested != -1 || g->hardware)
        return g;
    }
    if (requested != -1) {
      sd31_drop(&g->h);
      return NULL;
    }
    release_native(&g->native);
    g->backend = 0;
    g->hardware = false;
  }
  strcpy(g->name, "Superdeep CPU SIMD");
  return g;
}
I sd31_gpu_info(Gpu *g, I field) {
  if (field == -1)
    return g->backend;
  if (field == -2)
    return g->hardware;
  return field >= 0 && field < 256 ? (unsigned char)g->name[field] : 0;
}
static void destroy_buffer(void *ptr) {
  GpuBuffer *b = ptr;
  if (b->owner->backend)
    release_storage(&b->owner->native, &b->storage);
  else
    free(b->storage.data);
  sd31_drop(&b->owner->h);
}
GpuBuffer *sd31_gpu_alloc(Gpu *g, I count) {
  if (count < 1 || count > 33554432)
    return NULL;
  GpuBuffer *b = handle(sizeof *b, destroy_buffer);
  b->owner = g;
  b->count = count;
  sd31_ref(&g->h);
  if (g->backend) {
    if (!create_storage(&g->native, &b->storage, 4 * count)) {
      sd31_drop(&b->h);
      return NULL;
    }
    memset(b->storage.data, 0, 4 * count);
  } else {
    b->storage.data = calloc(count, 4);
    if (!b->storage.data) {
      sd31_drop(&b->h);
      return NULL;
    }
  }
  return b;
}
I sd31_gpu_len(GpuBuffer *b) { return b->count; }
static bool transfer_put(GpuBuffer *b, I offset, const void *bytes, I size) {
  if (offset < 0 || offset > b->count || size < 0 || size > b->count - offset)
    return false;
  if (size)
    memcpy((char *)b->storage.data + 4 * offset, bytes, size * 4);
  return true;
}
static bool transfer_get(GpuBuffer *b, I offset, void *bytes, I size) {
  if (offset < 0 || offset > b->count || size < 0 || size > b->count - offset)
    return false;
  if (size)
    memcpy(bytes, (char *)b->storage.data + 4 * offset, size * 4);
  return true;
}
bool sd31_gpu_put_f32(GpuBuffer *b, I off, void *data, I n) {
  return transfer_put(b, off, data, n);
}
bool sd31_gpu_put_u32(GpuBuffer *b, I off, void *data, I n) {
  return transfer_put(b, off, data, n);
}
bool sd31_gpu_get_f32(GpuBuffer *b, I off, void *data, I n) {
  return transfer_get(b, off, data, n);
}
bool sd31_gpu_get_u32(GpuBuffer *b, I off, void *data, I n) {
  return transfer_get(b, off, data, n);
}
static void destroy_kernel(void *ptr) {
  GpuKernel *k = ptr;
  if (k->pipeline)
    release_pipeline(&k->owner->native, k->pipeline);
  sd31_drop(&k->owner->h);
}
GpuKernel *sd31_gpu_kernel(Gpu *g, const char *code, I len) {
  if (len < 0 || len > 4194304 || (!g->backend && len))
    return NULL;
  GpuKernel *k = handle(sizeof *k, destroy_kernel);
  k->custom = len != 0;
  k->owner = g;
  sd31_ref(&g->h);
  if (g->backend) {
    k->pipeline = compile_native(&g->native, code, len);
    if (!k->pipeline) {
      sd31_drop(&k->h);
      return NULL;
    }
  }
  return k;
}
I sd31_gpu_run(GpuKernel *k, GpuBuffer *a, GpuBuffer *b, GpuBuffer *c, I n,
               I op, I cols, I inner, float scale, float bias, float quadratic,
               uint32_t mask) {
  Gpu *g = k->owner;
  if (g->backend && k->custom != (op == 5))
    return -1;
  if (a->owner != g || b->owner != g || c->owner != g || c == a || c == b ||
      n < 1 || n > 65535 * 64 || n > c->count || op < 0 || op > 5)
    return -1;
  if (op == 1) {
    if (cols < 1 || cols > n || n % cols || inner < 1 || inner > 33554432 ||
        (n / cols) * inner > a->count || inner * cols > b->count)
      return -1;
  } else if (n > a->count || n > b->count)
    return -1;
  if (!g->backend)
    return 0;
  Params p = {(uint32_t)n, (uint32_t)op, (uint32_t)cols, (uint32_t)inner,
              scale,       bias,         quadratic,      mask};
  return execute(&g->native, k->pipeline, &a->storage, &b->storage, &c->storage,
                 p)
             ? 1
             : -1;
}
