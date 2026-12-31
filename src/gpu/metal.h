// Objective-C messages use explicit prototypes for the arm64 calling
// convention, including the by-value MTLSize arguments.
#include <dlfcn.h>
typedef void *Obj;
typedef struct {
  size_t width, height, depth;
} Grid;
typedef struct {
  Obj dev, queue;
} Native;
typedef struct {
  Obj buffer;
  void *data;
} Storage;
typedef Obj Pipeline;
static const char shader[] =
#include "metal.inc"
    ;
static Obj (*selector)(const char *);
static Obj (*getclass)(const char *);
static void *send_msg;
static Obj (*new_device)(void);
static pthread_once_t metal_once = PTHREAD_ONCE_INIT;
static void load_metal(void) {
  Obj metal = dlopen("/System/Library/Frameworks/Metal.framework/Metal",
                     RTLD_NOW | RTLD_LOCAL);
  Obj objc = dlopen("/usr/lib/libobjc.A.dylib", RTLD_NOW | RTLD_LOCAL);
  if (!metal || !objc)
    return;
  selector = dlsym(objc, "sel_registerName");
  getclass = dlsym(objc, "objc_getClass");
  send_msg = dlsym(objc, "objc_msgSend");
  new_device = dlsym(metal, "MTLCreateSystemDefaultDevice");
}
#define SEND(O, S) ((Obj (*)(Obj, Obj))send_msg)(O, selector(S))
#define CALL(R, ...) ((R(*)(Obj, Obj, __VA_ARGS__))send_msg)
static Obj pool(void) { return SEND(getclass("NSAutoreleasePool"), "new"); }
static void drop_obj(Obj o) {
  if (o)
    ((void (*)(Obj, Obj))send_msg)(o, selector("release"));
}
static Obj string_obj(const char *s, size_t n) {
  return CALL(Obj, const char *, size_t,
              size_t)(SEND(getclass("NSString"), "alloc"),
                      selector("initWithBytes:length:encoding:"), s, n, 4);
}
static bool create_native(Native *n, char *name, bool *hardware) {
  pthread_once(&metal_once, load_metal);
  if (!selector || !getclass || !send_msg || !new_device)
    return false;
  Obj p = pool();
  n->dev = new_device();
  n->queue = SEND(n->dev, "newCommandQueue");
  if (n->queue) {
    const char *label = SEND(SEND(n->dev, "name"), "UTF8String");
    snprintf(name, 256, "%s", label ? label : "Apple Metal");
    *hardware = true;
  }
  drop_obj(p);
  return n->queue != NULL;
}
static void release_native(Native *n) {
  drop_obj(n->queue);
  drop_obj(n->dev);
}
static bool create_storage(Native *n, Storage *s, uint64_t bytes) {
  Obj p = pool();
  s->buffer = CALL(Obj, size_t, size_t)(
      n->dev, selector("newBufferWithLength:options:"), bytes, 0);
  s->data = SEND(s->buffer, "contents");
  drop_obj(p);
  return s->data != NULL;
}
static void release_storage(Native *n, Storage *s) {
  (void)n;
  drop_obj(s->buffer);
}
static Pipeline compile_native(Native *n, const char *source, size_t len) {
  Obj p = pool();
  Obj src = string_obj(len ? source : shader, len ? len : sizeof(shader) - 1);
  Obj entry = string_obj("compute", 7);
  Obj lib = src ? CALL(Obj, Obj, Obj, Obj *)(
                      n->dev, selector("newLibraryWithSource:options:error:"),
                      src, NULL, NULL)
                : NULL;
  Obj f = CALL(Obj, Obj)(lib, selector("newFunctionWithName:"), entry);
  Obj pipe =
      f ? CALL(Obj, Obj, Obj *)(
              n->dev, selector("newComputePipelineStateWithFunction:error:"), f,
              NULL)
        : NULL;
  drop_obj(f);
  drop_obj(lib);
  drop_obj(src);
  drop_obj(entry);
  drop_obj(p);
  return pipe;
}
static void release_pipeline(Native *n, Pipeline x) {
  (void)n;
  drop_obj(x);
}
static bool execute(Native *n, Pipeline pipe, Storage *a, Storage *b,
                    Storage *c, Params args) {
  Obj p = pool(), cmd = SEND(n->queue, "commandBuffer"),
      enc = SEND(cmd, "computeCommandEncoder");
  if (!enc) {
    drop_obj(p);
    return false;
  }
  CALL(void, Obj)(enc, selector("setComputePipelineState:"), pipe);
  Obj data[] = {a->buffer, b->buffer, c->buffer};
  for (size_t i = 0; i < 3; i++)
    CALL(void, Obj, size_t, size_t)(enc, selector("setBuffer:offset:atIndex:"),
                                    data[i], 0, i);
  CALL(void, const void *, size_t, size_t)(
      enc, selector("setBytes:length:atIndex:"), &args, sizeof args, 3);
  Grid total = {args.count, 1, 1}, local = {64, 1, 1};
  CALL(void, Grid, Grid)(
      enc, selector("dispatchThreads:threadsPerThreadgroup:"), total, local);
  ((void (*)(Obj, Obj))send_msg)(enc, selector("endEncoding"));
  ((void (*)(Obj, Obj))send_msg)(cmd, selector("commit"));
  ((void (*)(Obj, Obj))send_msg)(cmd, selector("waitUntilCompleted"));
  size_t status = ((size_t (*)(Obj, Obj))send_msg)(cmd, selector("status"));
  drop_obj(p);
  return status == 4;
}
#undef SEND
#undef CALL
