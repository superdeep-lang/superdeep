; Per-call resource ownership for recoverable native exports. A frame is
; local to one thread. Its registration table is shared by that call's
; scoped workers, since managed storage can move between them.
declare i32 @_setjmp(ptr) returns_twice
declare void @_longjmp(ptr, i32) noreturn
declare ptr @malloc(i64)

define internal ptr @rt.enter(ptr %frame, ptr %root) {
  %old = load ptr, ptr @rt.active
  %link = getelementptr %frame, ptr %frame, i32 0, i32 1
  store ptr %root, ptr %link
  store ptr %frame, ptr @rt.active
  store i1 false, ptr @rt.failed
  ret ptr %old
}

define internal ptr @rt.root() {
  %frame = load ptr, ptr @rt.active
  %link = getelementptr %frame, ptr %frame, i32 0, i32 1
  %r = load ptr, ptr %link
  ret ptr %r
}

; Capture before unwind, including when the message itself is a dynamic
; slice. Preserve an empty failure and replace embedded NULs for C clients.
define internal void @rt.raise(%slice %message) cold noreturn {
entry:
  %data = extractvalue %slice %message, 0
  %size = extractvalue %slice %message, 1
  %long = icmp ugt i64 %size, 1023
  %limit = select i1 %long, i64 1023, i64 %size
  br label %copy
copy:
  %i = phi i64 [0, %entry], [%next, %byte]
  %dest = getelementptr i8, ptr @rt.error, i64 %i
  %done = icmp eq i64 %i, %limit
  br i1 %done, label %throw, label %byte
byte:
  %src = getelementptr i8, ptr %data, i64 %i
  %ch = load i8, ptr %src
  %nul = icmp eq i8 %ch, 0
  %safe = select i1 %nul, i8 63, i8 %ch
  store i8 %safe, ptr %dest
  %next = add i64 %i, 1
  br label %copy
throw:
  store i8 0, ptr %dest
  store i1 true, ptr @rt.failed
  store i64 0, ptr @rt.used
  %frame = load ptr, ptr @rt.active
  call void @_longjmp(ptr %frame, i32 1)
  unreachable
}

; No allocation, I/O, or user code inside the critical section.
define internal ptr @rt.lock_bucket(ptr %root, ptr %p) {
  %addr = ptrtoint ptr %p to i64
  %scaled = lshr i64 %addr, 5
  %hash = xor i64 %scaled, %addr
  %idx = and i64 %hash, 63
  %slot = getelementptr %ledger, ptr %root, i32 0, i32 1, i64 %idx
  br label %spin
spin:
  %pair = cmpxchg ptr %root, i8 0, i8 1 acquire monotonic
  %ok = extractvalue {i8,i1} %pair, 1
  br i1 %ok, label %done, label %spin
done:
  ret ptr %slot
}

; Kind 0 is heap storage, positive values are mapping sizes, -1 is a
; descriptor, and -2 is a DIR stream. Borrowed ABI spans never register.
define internal void @rt.reclaim(ptr %p, i64 %kind, i1 %trap) {
  switch i64 %kind, label %map [i64 0, label %heap
                                i64 -1, label %descriptor
                                i64 -2, label %dir]
heap:
  call void @free(ptr %p)
  ret void
map:
  call i32 @munmap(ptr %p, i64 %kind)
  ret void
dir:
  call i32 @closedir(ptr %p)
  ret void
descriptor:
  ; Raw descriptors may be intentionally returned to the host on success.
  br i1 %trap, label %close, label %done
close:
  %key = ptrtoint ptr %p to i32
  %fd = lshr i32 %key, 1
  call i32 @close(i32 %fd)
  br label %done
done:
  ret void
}

define internal void @rt.track(ptr %p, i64 %kind) {
  br i1 $LIB, label %allocate, label %done
allocate:
  %node = call ptr @malloc(i64 24)
  %bad = icmp eq ptr %node, null
  br i1 %bad, label %oom, label %register
oom:
  call void @rt.reclaim(ptr %p, i64 %kind, i1 true)
  call void @rt.raise(%slice $OOM)
  unreachable
register:
  %root = call ptr @rt.root()
  %slot = call ptr @rt.lock_bucket(ptr %root, ptr %p)
  %head = load ptr, ptr %slot
  %a = insertvalue %resource poison, ptr %head, 0
  %b = insertvalue %resource %a, ptr %p, 1
  %c = insertvalue %resource %b, i64 %kind, 2
  store %resource %c, ptr %node
  store ptr %node, ptr %slot
  %live = getelementptr %ledger, ptr %root, i32 0, i32 2
  %count = load i64, ptr %live
  %inc = add i64 %count, 1
  store i64 %inc, ptr %live
  store atomic i8 0, ptr %root release, align 1
  br label %done
done:
  ret void
}

define internal void @rt.forget(ptr %p) {
  br i1 $LIB, label %lock, label %done
lock:
  %root = call ptr @rt.root()
  %bucket = call ptr @rt.lock_bucket(ptr %root, ptr %p)
  br label %lookup
lookup:
  %link = phi ptr [%bucket, %lock], [%node, %test]
  %node = load ptr, ptr %link
  %empty = icmp eq ptr %node, null
  br i1 %empty, label %unlock, label %test
test:
  %addr = getelementptr %resource, ptr %node, i32 0, i32 1
  %key = load ptr, ptr %addr
  %match = icmp eq ptr %key, %p
  br i1 %match, label %remove, label %lookup
remove:
  %next = load ptr, ptr %node
  store ptr %next, ptr %link
  %live = getelementptr %ledger, ptr %root, i32 0, i32 2
  %count = load i64, ptr %live
  %dec = sub i64 %count, 1
  store i64 %dec, ptr %live
  br label %unlock
unlock:
  store atomic i8 0, ptr %root release, align 1
  call void @free(ptr %node)
  br label %done
done:
  ret void
}

define internal void @rt.free(ptr %p) {
  call void @rt.forget(ptr %p)
  call void @free(ptr %p)
  ret void
}

define internal i32 @rt.unmap(ptr %p, i64 %n) {
  call void @rt.forget(ptr %p)
  %rc = call i32 @munmap(ptr %p, i64 %n)
  ret i32 %rc
}

define internal ptr @rt.fd_key(i32 %fd) {
  %shift = shl i32 %fd, 1
  %odd = or i32 %shift, 1
  %key = inttoptr i32 %odd to ptr
  ret ptr %key
}

define internal void @rt.track_fd(i32 %fd) {
  %open = icmp sge i32 %fd, 0
  br i1 %open, label %add, label %done
add:
  %key = call ptr @rt.fd_key(i32 %fd)
  call void @rt.track(ptr %key, i64 -1)
  br label %done
done:
  ret void
}

define internal i32 @rt.close(i32 %fd) {
  %key = call ptr @rt.fd_key(i32 %fd)
  call void @rt.forget(ptr %key)
  %rc = call i32 @close(i32 %fd)
  ret i32 %rc
}

; No workers remain at this point. Release each outstanding backing
; allocation exactly once, independently of moves or outstanding refcounts.
define internal void @rt.leave(ptr %saved, i1 %trap) {
entry:
  %root = call ptr @rt.root()
  store ptr %saved, ptr @rt.active
  store i1 %trap, ptr @rt.failed
  ; Allocation-free calls and normal drops skip the bucket scan.
  %live = getelementptr %ledger, ptr %root, i32 0, i32 2
  %count = load i64, ptr %live
  %clean = icmp eq i64 %count, 0
  br i1 %clean, label %end, label %bucket
bucket:
  %i = phi i64 [0, %entry], [%inc, %advance]
  %slot = getelementptr %ledger, ptr %root, i32 0, i32 1, i64 %i
  %head = load ptr, ptr %slot
  br label %loop
loop:
  %node = phi ptr [%head, %bucket], [%next, %release]
  %empty = icmp eq ptr %node, null
  br i1 %empty, label %advance, label %release
release:
  %entrydata = load %resource, ptr %node
  %next = extractvalue %resource %entrydata, 0
  %ptr = extractvalue %resource %entrydata, 1
  %kind = extractvalue %resource %entrydata, 2
  call void @rt.reclaim(ptr %ptr, i64 %kind, i1 %trap)
  call void @free(ptr %node)
  br label %loop
advance:
  %inc = add i64 %i, 1
  %done = icmp eq i64 %inc, 64
  br i1 %done, label %end, label %bucket
end:
  ret void
}

; A jump must never cross a pthread boundary or bypass the parent's joins.
; Each worker (including the local fallback) installs its own frame. One
; winner publishes a message, read only after all workers have returned.

define internal ptr @rt.task(ptr %tasks, i64 %index, ptr %fn, ptr %arg, ptr %failure) {
  %slot = getelementptr %task, ptr %tasks, i64 %index
  %a = insertvalue %task zeroinitializer, ptr %fn, 0
  %b = insertvalue %task %a, ptr %arg, 1
  %c = insertvalue %task %b, ptr %failure, 2
  br i1 $LIB, label %attach, label %plain
attach:
  %root = call ptr @rt.root()
  %d = insertvalue %task %c, ptr %root, 3
  store %task %d, ptr %slot
  ret ptr %slot
plain:
  store %task %c, ptr %slot
  ret ptr %slot
}

define internal ptr @rt.dispatch(ptr %slot) {
  %t = load %task, ptr %slot
  %fn = extractvalue %task %t, 0
  %arg = extractvalue %task %t, 1
  br i1 $LIB, label %protect, label %plain
plain:
  call ptr %fn(ptr %arg)
  ret ptr null
protect:
  %root = extractvalue %task %t, 3
  %frame = alloca %frame, align 16
  %inside = load i1, ptr @rt.in_worker
  %saved = call ptr @rt.enter(ptr %frame, ptr %root)
  %rc = call i32 @_setjmp(ptr %frame) returns_twice
  %ok = icmp eq i32 %rc, 0
  br i1 %ok, label %invoke, label %catch
invoke:
  call ptr %fn(ptr %arg)
  br label %done
catch:
  %failure = extractvalue %task %t, 2
  %pair = cmpxchg ptr %failure, i8 0, i8 1 acq_rel acquire
  %winner = extractvalue {i8,i1} %pair, 1
  br i1 %winner, label %copy, label %done
copy:
  %message = getelementptr %failure, ptr %failure, i32 0, i32 1
  call void @llvm.memcpy.p0.p0.i64(ptr %message, ptr @rt.error, i64 1024, i1 false)
  br label %done
done:
  store ptr %saved, ptr @rt.active
  store i1 %inside, ptr @rt.in_worker
  ret ptr null
}

define internal void @rt.joined(ptr %failure) {
  %flag = load atomic i8, ptr %failure acquire, align 1
  %bad = icmp ne i8 %flag, 0
  br i1 %bad, label %propagate, label %done
propagate:
  %data = getelementptr %failure, ptr %failure, i32 0, i32 1
  %n = call i64 @strlen(ptr %data)
  %s = insertvalue %slice zeroinitializer, ptr %data, 0
  %message = insertvalue %slice %s, i64 %n, 1
  call void @rt.die(%slice %message)
  unreachable
done:
  ret void
}
