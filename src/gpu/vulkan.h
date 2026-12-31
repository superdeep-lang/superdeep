// Vulkan 1.0 compute subset. All handles are 64 bits on supported hosts.
// No SDK or Vulkan import library is needed to build the compiler.
#include <dlfcn.h>
typedef void *V;
typedef uint32_t U;
typedef uint64_t L;
typedef struct {
  U type;
  const void *next;
} Header;
#define STRUCT(T) {T, NULL}
#define VK_API(X)                                                              \
  X(int, CreateInstance, (const void *, void *, V *))                          \
  X(void, DestroyInstance, (V, void *))                                        \
  X(int, EnumeratePhysicalDevices, (V, U *, V *))                              \
  X(void, GetPhysicalDeviceProperties, (V, void *))                            \
  X(void, GetPhysicalDeviceQueueFamilyProperties, (V, U *, void *))            \
  X(void, GetPhysicalDeviceMemoryProperties, (V, void *))                      \
  X(int, CreateDevice, (V, const void *, void *, V *))                         \
  X(void, DestroyDevice, (V, void *))                                          \
  X(void, GetDeviceQueue, (V, U, U, V *))                                      \
  X(int, CreateBuffer, (V, const void *, void *, V *))                         \
  X(void, GetBufferMemoryRequirements, (V, V, void *))                         \
  X(int, AllocateMemory, (V, const void *, void *, V *))                       \
  X(int, BindBufferMemory, (V, V, V, L))                                       \
  X(int, MapMemory, (V, V, L, L, U, void **))                                  \
  X(void, UnmapMemory, (V, V))                                                 \
  X(void, FreeMemory, (V, V, void *))                                          \
  X(void, DestroyBuffer, (V, V, void *))                                       \
  X(int, CreateDescriptorSetLayout, (V, const void *, void *, V *))            \
  X(void, DestroyDescriptorSetLayout, (V, V, void *))                          \
  X(int, CreatePipelineLayout, (V, const void *, void *, V *))                 \
  X(void, DestroyPipelineLayout, (V, V, void *))                               \
  X(int, CreateShaderModule, (V, const void *, void *, V *))                   \
  X(void, DestroyShaderModule, (V, V, void *))                                 \
  X(int, CreateComputePipelines, (V, V, U, const void *, void *, V *))         \
  X(void, DestroyPipeline, (V, V, void *))                                     \
  X(int, CreateDescriptorPool, (V, const void *, void *, V *))                 \
  X(void, DestroyDescriptorPool, (V, V, void *))                               \
  X(int, AllocateDescriptorSets, (V, const void *, V *))                       \
  X(void, UpdateDescriptorSets, (V, U, const void *, U, const void *))         \
  X(int, CreateCommandPool, (V, const void *, void *, V *))                    \
  X(void, DestroyCommandPool, (V, V, void *))                                  \
  X(int, AllocateCommandBuffers, (V, const void *, V *))                       \
  X(int, BeginCommandBuffer, (V, const void *))                                \
  X(void, CmdBindPipeline, (V, U, V))                                          \
  X(void, CmdBindDescriptorSets, (V, U, V, U, U, const V *, U, const U *))     \
  X(void, CmdPushConstants, (V, V, U, U, U, const void *))                     \
  X(void, CmdPipelineBarrier, (V, U, U, U, U, const void *, U, V, U, V))       \
  X(void, CmdDispatch, (V, U, U, U))                                           \
  X(int, EndCommandBuffer, (V))                                                \
  X(int, QueueSubmit, (V, U, const void *, V))                                 \
  X(int, QueueWaitIdle, (V))
#define MEMBER(t, n, args) t(*n) args;
typedef struct {
  VK_API(MEMBER)
} Vulkan;
#undef MEMBER
typedef struct {
  V so, instance, physical, dev, queue, set, layout;
  U family;
  Vulkan api;
} Native;
typedef struct {
  V buffer, memory;
  void *data;
} Storage;
typedef V Pipeline;
static const U shader[] = {
#include "spirv.inc"
};

static void release_native(Native *n) {
  Vulkan *v = &n->api;
  if (n->layout)
    v->DestroyPipelineLayout(n->dev, n->layout, NULL);
  if (n->set)
    v->DestroyDescriptorSetLayout(n->dev, n->set, NULL);
  if (n->dev)
    v->DestroyDevice(n->dev, NULL);
  if (n->instance)
    v->DestroyInstance(n->instance, NULL);
  if (n->so)
    dlclose(n->so);
}
static bool create_native(Native *n, char *name, bool *hardware) {
  Vulkan *v = &n->api;
  n->so = dlopen("libvulkan.so.1", RTLD_LOCAL | RTLD_NOW);
  if (!n->so)
    return false;
#define LOAD(t, f, args)                                                       \
  if (!(v->f = dlsym(n->so, "vk" #f)))                                         \
    return false;
  VK_API(LOAD)
#undef LOAD
  struct {
    Header h;
    U flags;
    V app;
    U nl;
    V layers;
    U ne;
    V ext;
  } ii = {.h = STRUCT(1)};
  if (v->CreateInstance(&ii, NULL, &n->instance))
    return false;
  V devices[32];
  U count = 32;
  if (v->EnumeratePhysicalDevices(n->instance, &count, devices) < 0)
    return false;
  // Prefer an integrated/discrete GPU, and identify CPU ICDs honestly.
  for (U i = 0; i < count && !*hardware; ++i) {
    struct {
      U version, driver, vendor, id, type;
      char label[256];
      L rest[512];
    } prop = {0};
    v->GetPhysicalDeviceProperties(devices[i], &prop);
    struct {
      U flags, count, bits, w, h, d;
    } q[64];
    U size = 64;
    v->GetPhysicalDeviceQueueFamilyProperties(devices[i], &size, q);
    for (U j = 0; j < size; ++j)
      if (q[j].count && (q[j].flags & 2)) {
        n->physical = devices[i];
        n->family = j;
        *hardware = prop.type == 1 || prop.type == 2;
        snprintf(name, 256, "%s", prop.label);
        break;
      }
  }
  if (!n->physical)
    return false;
  float priority = 1;
  struct {
    Header h;
    U flags, family, count;
    float *priority;
  } qi = {STRUCT(2), 0, n->family, 1, &priority};
  struct {
    Header h;
    U flags, count;
    V queues;
    U nl;
    V layers;
    U ne;
    V ext, features;
  } di = {.h = STRUCT(3), .count = 1, .queues = &qi};
  if (v->CreateDevice(n->physical, &di, NULL, &n->dev))
    return false;
  v->GetDeviceQueue(n->dev, n->family, 0, &n->queue);
  struct {
    U index, type, count, stage;
    V sampler;
  } bindings[3];
  for (U i = 0; i < 3; i++)
    bindings[i] = (__typeof__(*bindings)){i, 7, 1, 32, NULL};
  struct {
    Header h;
    U flags, count;
    V items;
  } si = {STRUCT(32), 0, 3, bindings};
  if (v->CreateDescriptorSetLayout(n->dev, &si, NULL, &n->set))
    return false;
  U range[] = {32, 0, sizeof(Params)};
  struct {
    Header h;
    U flags, count;
    V sets;
    U ranges;
    V range;
  } li = {STRUCT(30), 0, 1, &n->set, 1, range};
  return !v->CreatePipelineLayout(n->dev, &li, NULL, &n->layout);
}
static bool create_storage(Native *n, Storage *s, L bytes) {
  Vulkan *v = &n->api;
  V d = n->dev;
  struct {
    Header h;
    U flags;
    L size;
    U usage, sharing, count;
    V families;
  } bi = {.h = STRUCT(12), .size = bytes, .usage = 32};
  if (v->CreateBuffer(d, &bi, NULL, &s->buffer))
    return false;
  struct {
    L size, alignment;
    U mask;
  } req;
  v->GetBufferMemoryRequirements(d, s->buffer, &req);
  struct {
    U count;
    struct {
      U flags, heap;
    } types[32];
    L rest[128];
  } memory;
  v->GetPhysicalDeviceMemoryProperties(n->physical, &memory);
  for (U i = 0; i < memory.count; i++)
    if ((req.mask & (1u << i)) && (memory.types[i].flags & 6) == 6) {
      struct {
        Header h;
        L size;
        U type;
      } ai = {STRUCT(5), req.size, i};
      return !v->AllocateMemory(d, &ai, NULL, &s->memory) &&
             !v->BindBufferMemory(d, s->buffer, s->memory, 0) &&
             !v->MapMemory(d, s->memory, 0, bytes, 0, &s->data);
    }
  return false;
}
static void release_storage(Native *n, Storage *s) {
  if (s->data)
    n->api.UnmapMemory(n->dev, s->memory);
  if (s->buffer)
    n->api.DestroyBuffer(n->dev, s->buffer, NULL);
  if (s->memory)
    n->api.FreeMemory(n->dev, s->memory, NULL);
}
static Pipeline compile_native(Native *n, const char *source, size_t len) {
  if (len && (len < 20 || len % 4 || memcmp(source, "\x03\x02\x23\x07", 4)))
    return NULL;
  U *copy = NULL;
  if (len) {
    copy = malloc(len);
    if (!copy)
      return NULL;
    memcpy(copy, source, len);
  }
  struct {
    Header h;
    U flags;
    size_t size;
    const U *code;
  } si = {STRUCT(16), 0, len ? len : sizeof shader, len ? copy : shader};
  V module = NULL, pipeline = NULL;
  int err = n->api.CreateShaderModule(n->dev, &si, NULL, &module);
  free(copy);
  if (err)
    return NULL;
  struct Stage {
    Header h;
    U flags, stage;
    V module;
    const char *entry;
    V special;
  };
  struct {
    Header h;
    U flags;
    struct Stage stage;
    V layout, base;
    int index;
  } ci = {STRUCT(29), 0,    {STRUCT(18), 0, 32, module, "main", NULL},
          n->layout,  NULL, -1};
  err = n->api.CreateComputePipelines(n->dev, NULL, 1, &ci, NULL, &pipeline);
  n->api.DestroyShaderModule(n->dev, module, NULL);
  return err ? NULL : pipeline;
}
static void release_pipeline(Native *n, V p) {
  n->api.DestroyPipeline(n->dev, p, NULL);
}
static bool execute(Native *n, V pipeline, Storage *a, Storage *b, Storage *c,
                    Params p) {
  Vulkan *v = &n->api;
  V d = n->dev, pool = NULL, cmdpool = NULL, set, cmd;
  bool ok = false;
  U size[] = {7, 3};
  struct {
    Header h;
    U flags, max, count;
    V sizes;
  } pi = {STRUCT(33), 0, 1, 1, size};
  if (v->CreateDescriptorPool(d, &pi, NULL, &pool))
    return false;
  struct {
    Header h;
    V pool;
    U count;
    V layouts;
  } ai = {STRUCT(34), pool, 1, &n->set};
  if (v->AllocateDescriptorSets(d, &ai, &set))
    goto done;
  struct {
    V buffer;
    L offset, range;
  } bi[] = {
      {a->buffer, 0, ~0ULL}, {b->buffer, 0, ~0ULL}, {c->buffer, 0, ~0ULL}};
  struct {
    Header h;
    V dst;
    U index, element, count, type;
    V image, buffer, view;
  } writes[3];
  for (U i = 0; i < 3; i++)
    writes[i] =
        (__typeof__(*writes)){STRUCT(35), set, i, 0, 1, 7, NULL, &bi[i], NULL};
  v->UpdateDescriptorSets(d, 3, writes, 0, NULL);
  struct {
    Header h;
    U flags, family;
  } cp = {STRUCT(39), 0, n->family};
  if (v->CreateCommandPool(d, &cp, NULL, &cmdpool))
    goto done;
  struct {
    Header h;
    V pool;
    U level, count;
  } ca = {STRUCT(40), cmdpool, 0, 1};
  if (v->AllocateCommandBuffers(d, &ca, &cmd))
    goto done;
  struct {
    Header h;
    U flags;
    V inherit;
  } begin = {STRUCT(42), 1, NULL};
  if (v->BeginCommandBuffer(cmd, &begin))
    goto done;
  v->CmdBindPipeline(cmd, 1, pipeline);
  v->CmdBindDescriptorSets(cmd, 1, n->layout, 0, 1, &set, 0, NULL);
  v->CmdPushConstants(cmd, n->layout, 32, 0, sizeof p, &p);
  v->CmdDispatch(cmd, (p.count + 63) / 64, 1, 1);
  struct {
    Header h;
    U src, dst;
  } barrier = {STRUCT(46), 64, 32 | 8192};
  v->CmdPipelineBarrier(cmd, 2048, 2048 | 16384, 0, 1, &barrier, 0, NULL, 0,
                        NULL);
  if (v->EndCommandBuffer(cmd))
    goto done;
  struct {
    Header h;
    U waits;
    V sems, stages;
    U count;
    V cmds;
    U signals;
    V signals_obj;
  } sub = {STRUCT(4), 0, NULL, NULL, 1, &cmd, 0, NULL};
  ok = !v->QueueSubmit(n->queue, 1, &sub, NULL) && !v->QueueWaitIdle(n->queue);
done:
  if (cmdpool)
    v->DestroyCommandPool(d, cmdpool, NULL);
  v->DestroyDescriptorPool(d, pool, NULL);
  return ok;
}
#undef VK_API
#undef STRUCT
