; Runtime primitives for 64-bit POSIX. The compiler supplies literal diagnostics.
%frame = type { [$JUMP_BYTES x i8], ptr }
%ledger = type { i8, [64 x ptr], i64 }
%resource = type { ptr, ptr, i64 }
%failure = type { i8, [1024 x i8] }
%task = type { ptr, ptr, ptr, ptr }
%slice = type { ptr, i64, ptr }
@rt.argc = internal global i64 0
@rt.argv = internal global ptr null
; Slice views share ref-counted backing storage. Literals and argv have a null owner.
%storage = type { i64, ptr, i64, i1 }
@rt.stdout = internal thread_local global [65536 x i8] zeroinitializer, align 64
@rt.used = internal thread_local global i64 0
@rt.tty = internal global i1 false
; Only library calls have an active recoverable frame. The last
; message stays valid on this thread until the next native export.
@rt.active = internal thread_local global ptr null
@rt.failed = internal thread_local global i1 false
@rt.error = internal thread_local global [1024 x i8] zeroinitializer
declare i32 @isatty(i32)
declare void @llvm.memset.p0.i64(ptr, i8, i64, i1 immarg)
@rt.fmt.float = private constant [6 x i8] c"%.17g\00"
@rt.nl = private constant [1 x i8] c"\0A"

declare i32 @open(ptr, i32, ...)
declare i32 @close(i32)
declare i64 @read(i32, ptr, i64)
declare i64 @write(i32, ptr, i64)
declare i32 @snprintf(ptr, i64, ptr, ...)
declare ptr @calloc(i64, i64)
declare i32 @posix_memalign(ptr, i64, i64)
declare i32 @$FSTAT_FN(i32, ptr)
declare ptr @$ERRNO_FN()
declare ptr @mmap(ptr, i64, i32, i32, i32, i64)
declare i32 @munmap(ptr, i64)
declare i64 @lseek(i32, i64, i32)
declare void @free(ptr)
declare i64 @strlen(ptr)
declare i32 @memcmp(ptr, ptr, i64)
declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1 immarg)
declare double @llvm.sqrt.f64(double)
declare float @llvm.sqrt.f32(float)
declare void @exit(i32) noreturn

define internal void @rt.die(%slice %message) cold noreturn {
  %frame = load ptr, ptr @rt.active
  %active = icmp ne ptr %frame, null
  %recover = and i1 $LIB, %active
  br i1 %recover, label %trap, label %fatal
trap:
  br i1 $TESTING, label %report, label %raise
report:
  ; The last record on stderr is a length-suffixed diagnostic. This
  ; preserves newlines and NUL bytes separately from user writes.
  %len = extractvalue %slice %message, 1
  %trailer = alloca i64
  store i64 %len, ptr %trailer
  %suffix = insertvalue %slice {ptr null, i64 8, ptr null}, ptr %trailer, 0
  %sent = call i64 @rt.transfer(i32 2, %slice %message, i1 false)
  %written = call i64 @rt.transfer(i32 2, %slice %suffix, i1 false)
  br label %raise
raise:
  call void @rt.raise(%slice %message)
  unreachable
fatal:
  call void @rt.flush()
  %p = extractvalue %slice %message, 0
  %n = extractvalue %slice %message, 1
  call i64 @write(i32 2, ptr %p, i64 %n)
  call i64 @write(i32 2, ptr @rt.nl, i64 1)
  call void @exit(i32 1)
  unreachable
}

; Buffer allocations have lexical scope. The caller emits free on each exit edge.
define internal ptr @rt.buffer(i64 %n, i64 %stride) {
  %nonneg = icmp sge i64 %n, 0
  %max = udiv i64 9223372036854775807, %stride
  %fits = icmp ule i64 %n, %max
  %ok = and i1 %nonneg, %fits
  call void @rt.require(i1 %ok, %slice $SIZE)
  %empty = icmp eq i64 %n, 0
  %count = select i1 %empty, i64 1, i64 %n
  %p = call ptr @calloc(i64 %count, i64 %stride)
  %valid = icmp ne ptr %p, null
  call void @rt.require(i1 %valid, %slice $OOM)
  call void @rt.track(ptr %p, i64 0)
  ret ptr %p
}

define internal %slice @rt.arg(i64 %i) {
  %count = load i64, ptr @rt.argc
  %valid = icmp ult i64 %i, %count
  call void @rt.require(i1 %valid, %slice $ARG)
  %args = load ptr, ptr @rt.argv
  %ptr = getelementptr ptr, ptr %args, i64 %i
  %p = load ptr, ptr %ptr
  %n = call i64 @strlen(ptr %p)
  %t = insertvalue %slice zeroinitializer, ptr %p, 0
  %r = insertvalue %slice %t, i64 %n, 1
  ret %slice %r
}

; Parse the entire bounded input in the C numeric locale. NaN denotes
; failure internally and is converted to Option.None by the caller.
declare ptr @newlocale(i32, ptr, ptr)
declare void @freelocale(ptr)
declare ptr @uselocale(ptr)
declare double @strtod_l(ptr, ptr, ptr)
@rt.c_locale = private constant [2 x i8] c"C\00"
; Retain one immutable locale for this runtime. Independent callers (including
; foreign threads) can race on first use. Only the losing copies are freed.
@rt.numeric = internal global ptr null, align 8
define internal ptr @rt.numeric_locale() {
entry:
  %cached = load atomic ptr, ptr @rt.numeric acquire, align 8
  %ready = icmp ne ptr %cached, null
  br i1 %ready, label %hit, label %create
hit:
  ret ptr %cached
create:
  %local = call ptr @newlocale(i32 $NUMERIC_MASK, ptr @rt.c_locale, ptr null)
  %ok = icmp ne ptr %local, null
  call void @rt.require(i1 %ok, %slice $OOM)
  %pair = cmpxchg ptr @rt.numeric, ptr null, ptr %local acq_rel acquire
  %won = extractvalue {ptr, i1} %pair, 1
  br i1 %won, label %publish, label %discard
publish:
  ret ptr %local
discard:
  call void @freelocale(ptr %local)
  %winner = extractvalue {ptr, i1} %pair, 0
  ret ptr %winner
}

define internal double @rt.extended(%slice %text, i64 %mant, i64 %power, i1 %neg) {
  %v = call double @rt.float.slow(%slice %text)
  ret double %v
}
define internal double @rt.float.slow(%slice %text) noinline {
entry:
  %small = alloca [64 x i8], align 16
  %slot = alloca ptr
  %data = extractvalue %slice %text, 0
  %n = extractvalue %slice %text, 1
  %short = icmp ult i64 %n, 64
  br i1 %short, label %parse, label %allocate
allocate:
  %size = add i64 %n, 1
  %heap = call ptr @rt.buffer(i64 %size, i64 1)
  br label %parse
parse:
  %p = phi ptr [ %small, %entry ], [ %heap, %allocate ]
  call void @llvm.memcpy.p0.p0.i64(ptr %p, ptr %data, i64 %n, i1 false)
  %limit = getelementptr i8, ptr %p, i64 %n
  store i8 0, ptr %limit
  %loc = call ptr @rt.numeric_locale()
  %v = call double @strtod_l(ptr %p, ptr %slot, ptr %loc)
  %end = load ptr, ptr %slot
  %complete = icmp eq ptr %end, %limit
  %consumed = icmp ne ptr %end, %p
  %parsed = and i1 %complete, %consumed
  %bits = bitcast double %v to i64
  %mag = and i64 %bits, 9223372036854775807
  %finite = icmp ult i64 %mag, 9218868437227405312
  %valid = and i1 %parsed, %finite
  br i1 %short, label %done, label %release
release:
  call void @rt.free(ptr %p)
  br label %done
done:
  %answer = select i1 %valid, double %v, double 0x7FF8000000000000
  ret double %answer
}

define internal i64 @rt.open(%slice %path) {
  %p = call ptr @rt.cstring(%slice %path)
  %valid = icmp ne ptr %p, null
  call void @rt.require(i1 %valid, %slice $PATH)
  br label %opening
opening:
  %fd = call i32 (ptr, i32, ...) @open(ptr %p, i32 0)
  %failed = icmp slt i32 %fd, 0
  br i1 %failed, label %retry, label %finish
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %opening, label %finish
finish:
  call void @rt.free(ptr %p)
  call void @rt.track_fd(i32 %fd)
  %result = sext i32 %fd to i64
  ret i64 %result
}

define internal i32 @rt.fd(i64 %fd) {
  %ok = icmp ule i64 %fd, 2147483647
  call void @rt.require(i1 %ok, %slice $IO)
  %f = trunc i64 %fd to i32
  ret i32 %f
}

; Clear the cursor before writing. If stdout fails, the error path can
; still flush safely before reporting the error on stderr.
define internal void @rt.flush() {
  %size = load i64, ptr @rt.used
  %empty = icmp eq i64 %size, 0
  br i1 %empty, label %done, label %write
write:
  store i64 0, ptr @rt.used
  %view = insertvalue %slice { ptr @rt.stdout, i64 0, ptr null }, i64 %size, 1
  call void @rt.write(i64 1, %slice %view)
  br label %done
done:
  ret void
}

define internal void @rt.emit(%slice %s) alwaysinline {
entry:
  %n = extractvalue %slice %s, 1
  %pos = load i64, ptr @rt.used
  %space = sub i64 65536, %pos
  %fits = icmp ule i64 %n, %space
  br i1 %fits, label %copy, label %full
full:
  call void @rt.flush()
  %large = icmp uge i64 %n, 65536
  br i1 %large, label %direct, label %copy
direct:
  call void @rt.write(i64 1, %slice %s)
  ret void
copy:
  %start = phi i64 [%pos, %entry], [0, %full]
  %data = extractvalue %slice %s, 0
  %p = getelementptr i8, ptr @rt.stdout, i64 %start
  call void @llvm.memcpy.p0.p0.i64(ptr %p, ptr %data, i64 %n, i1 false)
  %next = add i64 %start, %n
  store i64 %next, ptr @rt.used
  ret void
}

define internal void @rt.line_end() {
  call void @rt.emit(%slice {ptr @rt.nl, i64 1, ptr null})
  %tty = load i1, ptr @rt.tty
  br i1 %tty, label %flush, label %done
flush:
  call void @rt.flush()
  br label %done
done:
  ret void
}

define internal void @rt.decimal(i64 %value, i1 %negative) {
  %buf = alloca [20 x i8], align 8
  %s = call %slice @rt.digits(ptr %buf, i64 %value, i1 %negative)
  call void @rt.emit(%slice %s)
  ret void
}

; Thread-local only. Do all allocation before switching. Restore before
; checking the formatting result or executing any code that can trap.
define internal i32 @rt.format.float(ptr %buf, double %value) {
  %loc = call ptr @rt.numeric_locale()
  %previous = call ptr @uselocale(ptr %loc)
  %ok = icmp ne ptr %previous, null
  call void @rt.require(i1 %ok, %slice $IO)
  %n = call i32 (ptr, i64, ptr, ...) @snprintf(ptr %buf, i64 64, ptr @rt.fmt.float, double %value)
  %restored = call ptr @uselocale(ptr %previous)
  %valid = icmp ne ptr %restored, null
  call void @rt.require(i1 %valid, %slice $IO)
  ret i32 %n
}
define internal %slice @rt.str.float(double %value) {
  %buf = call ptr @rt.aligned(i64 64)
  %n = call i32 @rt.format.float(ptr %buf, double %value)
  %ok = icmp ult i32 %n, 64
  call void @rt.require(i1 %ok, %slice $IO)
  %size = zext i32 %n to i64
  %text = call %slice @rt.owned(ptr %buf, i64 %size, i64 64, i1 false)
  ret %slice %text
}
define internal void @rt.print.int(i64 %val) {
  %negative = icmp slt i64 %val, 0
  %neg = sub i64 0, %val
  %magnitude = select i1 %negative, i64 %neg, i64 %val
  call void @rt.decimal(i64 %magnitude, i1 %negative)
  ret void
}
define internal void @rt.print.uint(i64 %val) {
  call void @rt.decimal(i64 %val, i1 false)
  ret void
}

define internal void @rt.print.float(double %val) {
  %buf = alloca [64 x i8]
  %n = call i32 @rt.format.float(ptr %buf, double %val)
  call void @rt.formatted(ptr %buf, i32 %n)
  ret void
}

define internal void @rt.formatted(ptr %buf, i32 %n) {
  %ok = icmp ult i32 %n, 64
  call void @rt.require(i1 %ok, %slice $IO)
  %size = zext i32 %n to i64
  %a = insertvalue %slice zeroinitializer, ptr %buf, 0
  %b = insertvalue %slice %a, i64 %size, 1
  call void @rt.emit(%slice %b)
  ret void
}
define internal ptr @rt.aligned(i64 %n) {
  %slot = alloca ptr
  %empty = icmp eq i64 %n, 0
  %bytes = select i1 %empty, i64 1, i64 %n
  %err = call i32 @posix_memalign(ptr %slot, i64 64, i64 %bytes)
  %ok = icmp eq i32 %err, 0
  call void @rt.require(i1 %ok, %slice $OOM)
  %data = load ptr, ptr %slot
  call void @rt.track(ptr %data, i64 0)
  ret ptr %data
}

define internal %slice @rt.owned(ptr %data, i64 %size, i64 %capacity, i1 %mapped) {
  %owner = call ptr @rt.buffer(i64 1, i64 ptrtoint (ptr getelementptr (%storage, ptr null, i64 1) to i64))
  %a = insertvalue %storage zeroinitializer, i64 1, 0
  %b = insertvalue %storage %a, ptr %data, 1
  %c = insertvalue %storage %b, i64 %capacity, 2
  %d = insertvalue %storage %c, i1 %mapped, 3
  store %storage %d, ptr %owner
  %x = insertvalue %slice poison, ptr %data, 0
  %y = insertvalue %slice %x, i64 %size, 1
  %z = insertvalue %slice %y, ptr %owner, 2
  ret %slice %z
}

; Only programs with scoped parallel calls need atomic ownership counts.
define internal void @rt.retain(%slice %s) alwaysinline {
  %p = extractvalue %slice %s, 2
  %owned = icmp ne ptr %p, null
  br i1 %owned, label %inc, label %end
inc:
  br i1 $CONCURRENT, label %atomic, label %serial
atomic:
  %prior = atomicrmw add ptr %p, i64 1 monotonic
  br label %end
serial:
  %old = load i64, ptr %p
  %next = add nuw i64 %old, 1
  store i64 %next, ptr %p
  br label %end
end:
  ret void
}

define internal void @rt.release(%slice %s) {
  %p = extractvalue %slice %s, 2
  %owned = icmp ne ptr %p, null
  br i1 %owned, label %dec, label %end
dec:
  br i1 $CONCURRENT, label %atomic, label %serial
atomic:
  %prior = atomicrmw sub ptr %p, i64 1 acq_rel
  %final = icmp eq i64 %prior, 1
  br i1 %final, label %dispose, label %end
serial:
  %old = load i64, ptr %p
  %next = sub nuw i64 %old, 1
  store i64 %next, ptr %p
  %last = icmp eq i64 %next, 0
  br i1 %last, label %dispose, label %end
dispose:
  %meta = load %storage, ptr %p
  %data = extractvalue %storage %meta, 1
  %capacity = extractvalue %storage %meta, 2
  %mapped = extractvalue %storage %meta, 3
  call void @rt.free(ptr %p)
  br i1 %mapped, label %unmap, label %heap
unmap:
  call i32 @rt.unmap(ptr %data, i64 %capacity)
  br label %end
heap:
  %stream = icmp eq ptr %data, null
  br i1 %stream, label %close, label %deallocate
close:
  %fd = trunc i64 %capacity to i32
  %status = call i32 @rt.close(i32 %fd)
  %ok = icmp eq i32 %status, 0
  call void @rt.require(i1 %ok, %slice $IO)
  br label %end
deallocate:
  call void @rt.free(ptr %data)
  br label %end
end:
  ret void
}

; Consume a and borrow b. Only append to exclusive writable storage.
define internal %slice @rt.concat(%slice %a, %slice %b) {
  %x = extractvalue %slice %a, 0
  %m = extractvalue %slice %a, 1
  %owner = extractvalue %slice %a, 2
  %y = extractvalue %slice %b, 0
  %n = extractvalue %slice %b, 1
  %size = add i64 %m, %n
  %ok = icmp sge i64 %size, 0
  call void @rt.require(i1 %ok, %slice $SIZE)
  %dynamic = icmp ne ptr %owner, null
  br i1 %dynamic, label %check, label %copy
check:
  %refs = load atomic i64, ptr %owner acquire, align 8
  %dp = getelementptr %storage, ptr %owner, i32 0, i32 1
  %cp = getelementptr %storage, ptr %owner, i32 0, i32 2
  %mp = getelementptr %storage, ptr %owner, i32 0, i32 3
  %data = load ptr, ptr %dp
  %capacity = load i64, ptr %cp
  %map = load i1, ptr %mp
  %unique = icmp eq i64 %refs, 1
  %start = icmp eq ptr %x, %data
  %space = icmp ule i64 %size, %capacity
  %heap = xor i1 %map, true
  %one = and i1 %unique, %start
  %room = and i1 %heap, %space
  %reuse = and i1 %one, %room
  br i1 %reuse, label %append, label %copy
append:
  %tail = getelementptr i8, ptr %x, i64 %m
  call void @llvm.memcpy.p0.p0.i64(ptr %tail, ptr %y, i64 %n, i1 false)
  %updated = insertvalue %slice %a, i64 %size, 1
  ret %slice %updated
copy:
  %twice = shl i64 %m, 1
  %grow = icmp sgt i64 %twice, %size
  %want = select i1 %grow, i64 %twice, i64 %size
  %small = icmp ult i64 %want, 64
  %cap = select i1 %small, i64 64, i64 %want
  %p = call ptr @rt.aligned(i64 %cap)
  %q = getelementptr i8, ptr %p, i64 %m
  call void @llvm.memcpy.p0.p0.i64(ptr %p, ptr %x, i64 %m, i1 false)
  call void @llvm.memcpy.p0.p0.i64(ptr %q, ptr %y, i64 %n, i1 false)
  call void @rt.release(%slice %a)
  %res = call %slice @rt.owned(ptr %p, i64 %size, i64 %cap, i1 false)
  ret %slice %res
}

; Chunks have a 16-byte header (previous, remaining) and grow downwards.
define internal ptr @rt.arena.alloc(ptr %head, i64 %n, i64 %stride) {
  %max = udiv i64 9223372036854775776, %stride
  %ok = icmp ule i64 %n, %max
  call void @rt.require(i1 %ok, %slice $SIZE)
  %bytes = mul i64 %n, %stride
  %rounded = add i64 %bytes, 15
  %need = and i64 %rounded, -16
  %old = load ptr, ptr %head
  %empty = icmp eq ptr %old, null
  br i1 %empty, label %alloc, label %check
check:
  %prev = getelementptr i64, ptr %old, i64 1
  %left = load i64, ptr %prev
  %fits = icmp uge i64 %left, %need
  br i1 %fits, label %use, label %alloc
alloc:
  %small = icmp ult i64 %need, 65536
  %size = select i1 %small, i64 65536, i64 %need
  %total = add i64 %size, 16
  %chunk = call ptr @rt.buffer(i64 %total, i64 1)
  store ptr %old, ptr %chunk
  store ptr %chunk, ptr %head
  br label %use
use:
  %block = phi ptr [%old, %check], [%chunk, %alloc]
  %free = phi i64 [%left, %check], [%size, %alloc]
  %rest = sub i64 %free, %need
  %cursor = getelementptr i64, ptr %block, i64 1
  store i64 %rest, ptr %cursor
  %offset = add i64 %rest, 16
  %ptr = getelementptr i8, ptr %block, i64 %offset
  ret ptr %ptr
}

define internal void @rt.arena.drop(ptr %head) {
entry:
  %first = load ptr, ptr %head
  br label %loop
loop:
  %chunk = phi ptr [%first, %entry], [%prev, %next]
  %empty = icmp eq ptr %chunk, null
  br i1 %empty, label %done, label %next
next:
  %prev = load ptr, ptr %chunk
  call void @rt.free(ptr %chunk)
  br label %loop
done:
  ret void
}

define internal i1 @rt.interrupted() {
  %p = call ptr @$ERRNO_FN()
  %err = load i32, ptr %p
  %retry = icmp eq i32 %err, $INTR
  ret i1 %retry
}

define internal void @rt.write(i64 %descriptor, %slice %s) {
entry:
  %fd = call i32 @rt.fd(i64 %descriptor)
  %n = call i64 @rt.transfer(i32 %fd, %slice %s, i1 false)
  %ok = icmp sge i64 %n, 0
  call void @rt.require(i1 %ok, %slice $IO)
  ret void
}

; Map stable regular files at offset zero. Preserve descriptor consumption.
define internal %slice @rt.read_all(i64 %descriptor) {
entry:
  %fd = call i32 @rt.fd(i64 %descriptor)
  %st = alloca [$STAT_BYTES x i8], align 16
  %status = call i32 @$FSTAT_FN(i32 %fd, ptr %st)
  %valid = icmp eq i32 %status, 0
  br i1 %valid, label %inspect, label %stream
inspect:
  %mp = getelementptr i8, ptr %st, i64 $MODE_AT
  %mode = load i$MODE_BITS, ptr %mp
  %kind = and i$MODE_BITS %mode, $MASK
  %regular = icmp eq i$MODE_BITS %kind, $REG
  %sp = getelementptr i8, ptr %st, i64 $SIZE_AT
  %len = load i64, ptr %sp
  %positive = icmp sgt i64 %len, 0
  %file = and i1 %regular, %positive
  br i1 %file, label %position, label %stream
position:
  %pos = call i64 @lseek(i32 %fd, i64 0, i32 1)
  %start = icmp eq i64 %pos, 0
  br i1 %start, label %choose, label %stream
choose:
  %large = icmp uge i64 %len, 65536
  br i1 %large, label %map, label %reserve
map:
  %addr = call ptr @mmap(ptr null, i64 %len, i32 $READ_PROT, i32 $PRIVATE_MAP, i32 %fd, i64 0)
  %mapped = icmp ne ptr %addr, inttoptr (i64 -1 to ptr)
  br i1 %mapped, label %seek, label %reserve
seek:
  %off = call i64 @lseek(i32 %fd, i64 %len, i32 0)
  %ok = icmp eq i64 %off, %len
  br i1 %ok, label %view, label %undo
view:
  call void @rt.track(ptr %addr, i64 %len)
  %s = call %slice @rt.owned(ptr %addr, i64 %len, i64 %len, i1 true)
  ret %slice %s
undo:
  call i32 @rt.unmap(ptr %addr, i64 %len)
  br label %reserve
reserve:
  %safe = icmp ult i64 %len, 9223372036854775807
  call void @rt.require(i1 %safe, %slice $SIZE)
  %hint = add i64 %len, 1
  br label %begin
stream:
  br label %begin
begin:
  %initial = phi i64 [8192, %stream], [%hint, %reserve]
  %buf = call ptr @rt.aligned(i64 %initial)
  br label %test
test:
  %p = phi ptr [%buf, %begin], [%new, %grow], [%p, %advance], [%p, %retry]
  %cap = phi i64 [%initial, %begin], [%twice, %grow], [%cap, %advance], [%cap, %retry]
  %used = phi i64 [0, %begin], [%used, %grow], [%next, %advance], [%used, %retry]
  %full = icmp eq i64 %used, %cap
  br i1 %full, label %grow, label %receive
grow:
  %twice = shl i64 %cap, 1
  %fits = icmp sgt i64 %twice, 0
  call void @rt.require(i1 %fits, %slice $SIZE)
  %new = call ptr @rt.aligned(i64 %twice)
  call void @llvm.memcpy.p0.p0.i64(ptr %new, ptr %p, i64 %used, i1 false)
  call void @rt.free(ptr %p)
  br label %test
receive:
  %dest = getelementptr i8, ptr %p, i64 %used
  %room = sub i64 %cap, %used
  %big = icmp ugt i64 %room, 1048576
  %size = select i1 %big, i64 1048576, i64 %room
  %got = call i64 @read(i32 %fd, ptr %dest, i64 %size)
  %err = icmp slt i64 %got, 0
  br i1 %err, label %retry, label %advance
retry:
  %intr = call i1 @rt.interrupted()
  call void @rt.require(i1 %intr, %slice $IO)
  br label %test
advance:
  %next = add i64 %used, %got
  %eof = icmp eq i64 %got, 0
  br i1 %eof, label %finish, label %test
finish:
  %result = call %slice @rt.owned(ptr %p, i64 %used, i64 %cap, i1 false)
  ret %slice %result
}

; A kernel reads only borrowed bytes and its seed. Workers never touch
; reference counts, language variables or one another's accumulators.
%job = type {ptr, ptr, i64, i1, %totals, i64, i1, i32, i64, ptr}
declare i32 @pthread_create(ptr, ptr, ptr, ptr)
declare i32 @pthread_join(i64, ptr)
declare i64 @sysconf(i32)
@rt.cpus = internal global i64 0, align 8
$CPU_PROBE

define internal i64 @rt.worker_limit(i64 %max) {
entry:
  %one = icmp ule i64 %max, 1
  br i1 %one, label %done_one, label %load
done_one:
  ret i64 1
load:
  %cached = load atomic i64, ptr @rt.cpus acquire, align 8
  %ready = icmp sgt i64 %cached, 0
  br i1 %ready, label %clamp, label %detect
detect:
  %detected = call i64 @rt.detect_cpus()
  store atomic i64 %detected, ptr @rt.cpus release, align 8
  br label %clamp
clamp:
  %cpus = phi i64 [%cached, %load], [%detected, %detect]
  %less = icmp ult i64 %cpus, %max
  %limit = select i1 %less, i64 %cpus, i64 %max
  ret i64 %limit
}

define internal ptr @rt.worker(ptr %job) {
  %args = load {ptr,ptr,i64,i1}, ptr %job
  %kernel = extractvalue {ptr,ptr,i64,i1} %args, 0
  %p = extractvalue {ptr,ptr,i64,i1} %args, 1
  %n = extractvalue {ptr,ptr,i64,i1} %args, 2
  %seed = extractvalue {ptr,ptr,i64,i1} %args, 3
  %dest = getelementptr %job, ptr %job, i32 0, i32 4
  %file = getelementptr %job, ptr %job, i32 0, i32 7
  %fd = load i32, ptr %file
  %stream = icmp sge i32 %fd, 0
  br i1 %stream, label %input, label %direct
input:
  %pos = getelementptr %job, ptr %job, i32 0, i32 8
  %offset = load i64, ptr %pos
  %lut = getelementptr %job, ptr %job, i32 0, i32 9
  %table = load ptr, ptr %lut
  call void @rt.stripe(ptr %kernel, i32 %fd, i64 %offset, i64 %n, i1 %seed, ptr %table, ptr %dest)
  ret ptr null
direct:
  %result = call %totals %kernel(ptr %p, i64 %n, i1 %seed)
  store %totals %result, ptr %dest
  ret ptr null
}

define internal %totals @rt.run(ptr %kernel, %slice %desc, i1 %initial, ptr %table) {
entry:
  %p = extractvalue %slice %desc, 0
  %n = extractvalue %slice %desc, 1
  %small = icmp ult i64 %n, $STRIPE_MIN
  br i1 %small, label %direct, label %check_workers
check_workers:
  %workers = call i64 @rt.worker_limit(i64 $WORKERS)
  %memory = icmp ne ptr %p, null
  %single = icmp ule i64 %workers, 1
  %serial_mem = and i1 %memory, %single
  br i1 %serial_mem, label %direct, label %setup
direct:
  %only = call %totals %kernel(ptr %p, i64 %n, i1 %initial)
  ret %totals %only
setup:
  ; Workers cannot observe pending output, including on I/O failure.
  call void @rt.flush()
  br i1 %memory, label %prepare, label %descriptor
descriptor:
  %meta = extractvalue %slice %desc, 2
  %field = getelementptr %storage, ptr %meta, i32 0, i32 2
  %wide = load i64, ptr %field
  %file = trunc i64 %wide to i32
  br label %prepare
prepare:
  %fd = phi i32 [-1, %setup], [%file, %descriptor]
  %tasks = alloca [$WORKERS x %task]
  %failure = alloca %failure
  store i8 0, ptr %failure
  %jobs = alloca [$WORKERS x %job], align 64
  %stride = udiv i64 %n, %workers
  %last_idx = sub i64 %workers, 1
  %has_table = icmp ne ptr %table, null
  %stateful = and i1 %has_table, %memory
  br label %launch
launch:
  %k = phi i64 [0, %prepare], [%next, %step]
  %offset = mul i64 %stride, %k
  %base = getelementptr i8, ptr %p, i64 %offset
  %rest = sub i64 %n, %offset
  %last = icmp eq i64 %k, %last_idx
  %len = select i1 %last, i64 %rest, i64 %stride
  %later = icmp ne i64 %k, 0
  %boundary = and i1 %later, %stateful
  br i1 %boundary, label %lookbehind, label %start
lookbehind:
  %prev = getelementptr i8, ptr %base, i64 -1
  %byte = load i8, ptr %prev
  %idx = zext i8 %byte to i64
  %flag = getelementptr i8, ptr %table, i64 %idx
  %bit = load i8, ptr %flag
  %carry = trunc i8 %bit to i1
  br label %start
start:
  %seed = phi i1 [%initial, %launch], [%carry, %lookbehind]
  %a = insertvalue %job zeroinitializer, ptr %kernel, 0
  %b = insertvalue %job %a, ptr %base, 1
  %c = insertvalue %job %b, i64 %len, 2
  %d = insertvalue %job %c, i1 %seed, 3
  %item = getelementptr %job, ptr %jobs, i64 %k
  %e = insertvalue %job %d, i32 %fd, 7
  %f = insertvalue %job %e, i64 %offset, 8
  %g = insertvalue %job %f, ptr %table, 9
  store %job %g, ptr %item
  %task = call ptr @rt.task(ptr %tasks, i64 %k, ptr @rt.worker, ptr %item, ptr %failure)
  br i1 %last, label %step, label %spawn
spawn:
  %tid = getelementptr %job, ptr %item, i32 0, i32 5
  %status = call i32 @pthread_create(ptr %tid, ptr null, ptr @rt.dispatch, ptr %task)
  %started = icmp eq i32 %status, 0
  %active = getelementptr %job, ptr %item, i32 0, i32 6
  store i1 %started, ptr %active
  br i1 %started, label %step, label %fallback
fallback:
  call ptr @rt.dispatch(ptr %task)
  br label %step
step:
  %next = add i64 %k, 1
  br i1 %last, label %local, label %launch
local:
  call ptr @rt.dispatch(ptr %task)
  br label %wait
wait:
  %i = phi i64 [0, %local], [%inc, %combine]
  %sum = phi <$COUNTERS x i64> [zeroinitializer, %local], [%new, %combine]
  %j = getelementptr %job, ptr %jobs, i64 %i
  %ap = getelementptr %job, ptr %j, i32 0, i32 6
  %running = load i1, ptr %ap
  br i1 %running, label %join, label %combine
join:
  %tp = getelementptr %job, ptr %j, i32 0, i32 5
  %thread = load i64, ptr %tp
  %error = call i32 @pthread_join(i64 %thread, ptr null)
  %ok = icmp eq i32 %error, 0
  call void @rt.require(i1 %ok, %slice $IO)
  br label %combine
combine:
  %out = getelementptr %job, ptr %j, i32 0, i32 4
  %partial = load <$COUNTERS x i64>, ptr %out, align 8
  %new = add <$COUNTERS x i64> %sum, %partial
  %inc = add i64 %i, 1
  %done = icmp eq i64 %inc, %workers
  br i1 %done, label %finish, label %wait
finish:
  call void @rt.joined(ptr %failure)
  store <$COUNTERS x i64> %new, ptr %out, align 8
  %result = load %totals, ptr %out
  ret %totals %result
}

; A private input for one proven scan. Non-null data keeps the ordinary
; string ABI. A null payload here means capacity holds an owned descriptor,
; usable only by rt.run and released when the last borrow ends.
define internal %slice @rt.stream(%slice %path) {
  %wide = call i64 @rt.open(%slice %path)
  %opened = icmp sge i64 %wide, 0
  br i1 %opened, label %inspect, label %error
error:
  %message = call %slice @rt.concat(%slice $OPEN, %slice %path)
  call void @rt.die(%slice %message)
  unreachable
inspect:
  %fd = trunc i64 %wide to i32
  %st = alloca [$STAT_BYTES x i8], align 16
  %status = call i32 @$FSTAT_FN(i32 %fd, ptr %st)
  %valid = icmp eq i32 %status, 0
  br i1 %valid, label %size, label %fallback
size:
  %mp = getelementptr i8, ptr %st, i64 $MODE_AT
  %mode = load i$MODE_BITS, ptr %mp
  %kind = and i$MODE_BITS %mode, $MASK
  %regular = icmp eq i$MODE_BITS %kind, $REG
  %sp = getelementptr i8, ptr %st, i64 $SIZE_AT
  %len = load i64, ptr %sp
  %large = icmp sge i64 %len, $STRIPE_MIN
  %eligible = and i1 %regular, %large
  br i1 %eligible, label %check, label %fallback
check:
  %current = call i64 @lseek(i32 %fd, i64 0, i32 1)
  %start = icmp eq i64 %current, 0
  br i1 %start, label %stream, label %fallback
stream:
  %s = call %slice @rt.owned(ptr null, i64 %len, i64 %wide, i1 false)
  ret %slice %s
fallback:
  %data = call %slice @rt.read_all(i64 %wide)
  %closed = call i32 @rt.close(i32 %fd)
  %ok = icmp eq i32 %closed, 0
  call void @rt.require(i1 %ok, %slice $IO)
  ret %slice %data
}

declare i64 @pread(i32, ptr, i64, i64)
define internal i64 @rt.positioned(i32 %fd, ptr %p, i64 %n, i64 %offset) {
entry:
  br label %read
read:
  %got = call i64 @pread(i32 %fd, ptr %p, i64 %n, i64 %offset)
  %error = icmp slt i64 %got, 0
  br i1 %error, label %retry, label %check
retry:
  %intr = call i1 @rt.interrupted()
  call void @rt.require(i1 %intr, %slice $IO)
  br label %read
check:
  %progress = icmp ne i64 %got, 0
  call void @rt.require(i1 %progress, %slice $IO)
  ret i64 %got
}

define internal void @rt.stripe(ptr %kernel, i32 %fd, i64 %off, i64 %n, i1 %seed, ptr %table, ptr %dest) {
entry:
  %buf = call ptr @rt.aligned(i64 262144)
  %later = icmp ne i64 %off, 0
  %stateful = icmp ne ptr %table, null
  %boundary = and i1 %later, %stateful
  br i1 %boundary, label %lookbehind, label %start
lookbehind:
  %before = sub i64 %off, 1
  call i64 @rt.positioned(i32 %fd, ptr %buf, i64 1, i64 %before)
  %byte = load i8, ptr %buf
  %idx = zext i8 %byte to i64
  %flag = getelementptr i8, ptr %table, i64 %idx
  %bit = load i8, ptr %flag
  %initial = trunc i8 %bit to i1
  br label %start
start:
  %first = phi i1 [%seed, %entry], [%initial, %lookbehind]
  br label %loop
loop:
  %i = phi i64 [0, %start], [%next, %loop]
  %prev = phi i1 [%first, %start], [%carry, %loop]
  %total = phi <$COUNTERS x i64> [zeroinitializer, %start], [%new, %loop]
  %here = add i64 %off, %i
  %rem = sub i64 %n, %i
  %big = icmp ugt i64 %rem, 262144
  %size = select i1 %big, i64 262144, i64 %rem
  %got = call i64 @rt.positioned(i32 %fd, ptr %buf, i64 %size, i64 %here)
  %result = call %totals %kernel(ptr %buf, i64 %got, i1 %prev)
  %state = extractvalue %totals %result, $COUNTERS
  %carry = trunc i64 %state to i1
  store %totals %result, ptr %dest
  %partial = load <$COUNTERS x i64>, ptr %dest, align 8
  %new = add <$COUNTERS x i64> %total, %partial
  %next = add i64 %i, %got
  %more = icmp ult i64 %next, %n
  br i1 %more, label %loop, label %done
done:
  store <$COUNTERS x i64> %new, ptr %dest, align 8
  call void @rt.free(ptr %buf)
  ret void
}

; Four independent dependency chains per stripe. No heap scratch.
%histjob = type { ptr, i64, i64, i1, [256 x i64] }
define internal void @rt.bump(ptr %bank, ptr %p, i64 %i) alwaysinline {
  %a = getelementptr i8, ptr %p, i64 %i
  %b = load i8, ptr %a
  %x = zext i8 %b to i64
  %addr = getelementptr i64, ptr %bank, i64 %x
  %old = load i64, ptr %addr
  %new = add i64 %old, 1
  store i64 %new, ptr %addr
  ret void
}
define internal ptr @rt.hist.worker(ptr %job) noinline {
entry:
  %p = load ptr, ptr %job
  %np = getelementptr %histjob, ptr %job, i32 0, i32 1
  %n = load i64, ptr %np
  %out = getelementptr %histjob, ptr %job, i32 0, i32 4
  %a = alloca [1024 x i64], align 64
  call void @llvm.memset.p0.i64(ptr %a, i8 0, i64 8192, i1 false)
  %b = getelementptr i64, ptr %a, i64 256
  %c = getelementptr i64, ptr %a, i64 512
  %d = getelementptr i64, ptr %a, i64 768
  %limit = and i64 %n, -4
  br label %loop
loop:
  %i = phi i64 [0, %entry], [%next, %loop]
  %j = add i64 %i, 1
  %k = add i64 %i, 2
  %l = add i64 %i, 3
  call void @rt.bump(ptr %a, ptr %p, i64 %i)
  call void @rt.bump(ptr %b, ptr %p, i64 %j)
  call void @rt.bump(ptr %c, ptr %p, i64 %k)
  call void @rt.bump(ptr %d, ptr %p, i64 %l)
  %next = add i64 %i, 4
  %more = icmp ult i64 %next, %limit
  br i1 %more, label %loop, label %tail
tail:
  %t = phi i64 [%limit, %loop], [%inc, %one]
  %left = icmp ult i64 %t, %n
  br i1 %left, label %one, label %fold
one:
  call void @rt.bump(ptr %a, ptr %p, i64 %t)
  %inc = add i64 %t, 1
  br label %tail
fold:
  %x = phi i64 [0, %tail], [%y, %fold]
  %ap = getelementptr i64, ptr %a, i64 %x
  %bp = getelementptr i64, ptr %b, i64 %x
  %cp = getelementptr i64, ptr %c, i64 %x
  %dp = getelementptr i64, ptr %d, i64 %x
  %op = getelementptr i64, ptr %out, i64 %x
  %av = load i64, ptr %ap
  %bv = load i64, ptr %bp
  %cv = load i64, ptr %cp
  %dv = load i64, ptr %dp
  %ab = add i64 %av, %bv
  %cd = add i64 %cv, %dv
  %total = add i64 %ab, %cd
  store i64 %total, ptr %op
  %y = add i64 %x, 1
  %again = icmp ult i64 %y, 256
  br i1 %again, label %fold, label %exit
exit:
  ret ptr null
}
; Called with n >= 4096. Every stripe therefore contains at least four bytes.
define internal void @rt.hist(ptr %p, i64 %n, ptr %dest) noinline {
entry:
  %jobs = alloca [$WORKERS x %histjob], align 64
  %big = icmp uge i64 %n, $STRIPE_MIN
  %cap = call i64 @rt.worker_limit(i64 $WORKERS)
  %workers = select i1 %big, i64 %cap, i64 1
  %stride = udiv i64 %n, %workers
  call void @llvm.memset.p0.i64(ptr %dest, i8 0, i64 2048, i1 false)
  br label %launch
launch:
  %i = phi i64 [0, %entry], [%next, %advance]
  %next = add i64 %i, 1
  %last = icmp eq i64 %next, %workers
  %off = mul i64 %i, %stride
  %base = getelementptr i8, ptr %p, i64 %off
  %rem = sub i64 %n, %off
  %len = select i1 %last, i64 %rem, i64 %stride
  %job = getelementptr %histjob, ptr %jobs, i64 %i
  %np = getelementptr %histjob, ptr %job, i32 0, i32 1
  %tid = getelementptr %histjob, ptr %job, i32 0, i32 2
  %flag = getelementptr %histjob, ptr %job, i32 0, i32 3
  store ptr %base, ptr %job
  store i64 %len, ptr %np
  store i1 false, ptr %flag
  br i1 %last, label %local, label %spawn
spawn:
  %res = call i32 @pthread_create(ptr %tid, ptr null, ptr @rt.hist.worker, ptr %job)
  %ok = icmp eq i32 %res, 0
  store i1 %ok, ptr %flag
  br i1 %ok, label %advance, label %local
local:
  call ptr @rt.hist.worker(ptr %job)
  br label %advance
advance:
  br i1 %last, label %wait, label %launch
wait:
  %j = phi i64 [0, %advance], [%inc, %step]
  %cur = getelementptr %histjob, ptr %jobs, i64 %j
  %f = getelementptr %histjob, ptr %cur, i32 0, i32 3
  %running = load i1, ptr %f
  br i1 %running, label %join, label %merge
join:
  %tp = getelementptr %histjob, ptr %cur, i32 0, i32 2
  %id = load i64, ptr %tp
  %status = call i32 @pthread_join(i64 %id, ptr null)
  %valid = icmp eq i32 %status, 0
  call void @rt.require(i1 %valid, %slice $IO)
  br label %merge
merge:
  %x = phi i64 [0, %wait], [0, %join], [%y, %merge]
  %ptr = getelementptr %histjob, ptr %cur, i32 0, i32 4, i64 %x
  %target = getelementptr i64, ptr %dest, i64 %x
  %a = load i64, ptr %ptr
  %b = load i64, ptr %target
  %sum = add i64 %a, %b
  store i64 %sum, ptr %target
  %y = add i64 %x, 1
  %more = icmp ult i64 %y, 256
  br i1 %more, label %merge, label %step
step:
  %inc = add i64 %j, 1
  %done = icmp eq i64 %inc, %workers
  br i1 %done, label %finish, label %wait
finish:
  ret void
}

!2 = !{!"branch_weights", i32 10000, i32 1}
%vec = type { ptr, i64, i64 }
@rt.empty = internal global i8 0
; All Vec specializations share one growth path, including size and OOM checks.
; A reserve requests a minimum capacity, with zero and smaller requests
; leaving the allocation alone. The descriptor's length never changes.
; Capacities fit in 63 bits. The high bit records anonymous mappings.
; Growth and final destruction must use the original allocation size.
define internal void @rt.vec.dispose(ptr %data, i64 %raw, i64 %stride) {
  %mapped = icmp slt i64 %raw, 0
  br i1 %mapped, label %unmap, label %heap
unmap:
  %cap = and i64 %raw, 9223372036854775807
  %bytes = mul i64 %cap, %stride
  %status = call i32 @rt.unmap(ptr %data, i64 %bytes)
  %ok = icmp eq i32 %status, 0
  call void @rt.require(i1 %ok, %slice $IO)
  ret void
heap:
  call void @rt.free(ptr %data)
  ret void
}

; Only scalars can be resized. Remove a suffix by shortening its lifetime,
; and zero every newly visible element, even after a shrink within capacity.
define internal void @rt.vec.resize(ptr %desc, i64 %stride, i64 %want) {
  %lp = getelementptr %vec, ptr %desc, i32 0, i32 1
  %cp = getelementptr %vec, ptr %desc, i32 0, i32 2
  %len = load i64, ptr %lp
  %cap = load i64, ptr %cp
  %extend = icmp ugt i64 %want, %len
  br i1 %extend, label %check, label %done
check:
  %max = udiv i64 9223372036854775807, %stride
  %fits = icmp ule i64 %want, %max
  call void @rt.require(i1 %fits, %slice $SIZE)
  %fresh = icmp eq i64 %cap, 0
  %total = mul i64 %want, %stride
  %large = icmp uge i64 %total, 1048576
  %map = and i1 %fresh, %large
  br i1 %map, label %allocate, label %extend_existing
allocate:
  ; Anonymous pages are zero-filled on first touch. Fall back to
  ; posix_memalign plus clearing if the mapping cannot be obtained.
  %block = call ptr @mmap(ptr null, i64 %total, i32 $RW_PROT, i32 $ANON_FLAGS, i32 -1, i64 0)
  %ok = icmp ne ptr %block, inttoptr (i64 -1 to ptr)
  br i1 %ok, label %install, label %extend_existing
install:
  call void @rt.track(ptr %block, i64 %total)
  %tagged = or i64 %want, -9223372036854775808
  store ptr %block, ptr %desc
  store i64 %tagged, ptr %cp
  br label %done
extend_existing:
  call void @rt.vec.reserve(ptr %desc, i64 %stride, i64 %want)
  %p = load ptr, ptr %desc
  %used = mul i64 %stride, %len
  %start = getelementptr i8, ptr %p, i64 %used
  %extra = sub i64 %want, %len
  %bytes = mul i64 %stride, %extra
  call void @llvm.memset.p0.i64(ptr %start, i8 0, i64 %bytes, i1 false)
  br label %done
done:
  store i64 %want, ptr %lp
  ret void
}

; Null is Option[str].None on read failure. EOF is Some("").
define internal %slice @rt.read_chunk(i64 %descriptor, i64 %size) {
  call void @rt.flush()
  %fd = call i32 @rt.fd(i64 %descriptor)
  %ok = icmp sgt i64 %size, 0
  call void @rt.require(i1 %ok, %slice $SIZE)
  %data = call ptr @rt.aligned(i64 %size)
  br label %receive
receive:
  %n = call i64 @read(i32 %fd, ptr %data, i64 %size)
  %bad = icmp slt i64 %n, 0
  br i1 %bad, label %retry, label %done
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %receive, label %error
error:
  call void @rt.free(ptr %data)
  ret %slice zeroinitializer
done:
  %s = call %slice @rt.owned(ptr %data, i64 %n, i64 %size, i1 false)
  ret %slice %s
}

declare ptr @memchr(ptr, i32, i64)

declare i16 @llvm.cttz.i16(i16, i1 immarg)

declare i1 @llvm.vector.reduce.or.v16i1(<16 x i1>)

; Scoped workers take a nonempty range. Store pthread state separately so
; launching a worker never races with its load of the immutable job.
%range = type {ptr,ptr,ptr,i64,i64}
@rt.in_worker = internal thread_local global i1 false

define internal ptr @rt.range(ptr %p) {
  store i1 true, ptr @rt.in_worker
  %job = load %range, ptr %p
  %kernel = extractvalue %range %job, 0
  %ctx = extractvalue %range %job, 1
  %base = extractvalue %range %job, 2
  %lo = extractvalue %range %job, 3
  %hi = extractvalue %range %job, 4
  call void %kernel(ptr %ctx, ptr %base, i64 %lo, i64 %hi)
  call void @rt.flush()
  store i1 false, ptr @rt.in_worker
  ret ptr null
}

define internal void @rt.parallel(ptr %kernel, ptr %ctx, ptr %base, i64 %n, i1 %cpu_bound) {
entry:
  %empty = icmp eq i64 %n, 0
  br i1 %empty, label %done, label %choose
choose:
  %nested = load i1, ptr @rt.in_worker
  br i1 %nested, label %direct, label %bound
bound:
  br i1 %cpu_bound, label %cpu, label %pick
cpu:
  %cap = call i64 @rt.worker_limit(i64 $WORKERS)
  br label %pick
pick:
  %limit = phi i64 [$WORKERS, %bound], [%cap, %cpu]
  %few = icmp ult i64 %n, %limit
  %count = select i1 %few, i64 %n, i64 %limit
  %one = icmp ule i64 %count, 1
  br i1 %one, label %direct, label %setup
direct:
  call void %kernel(ptr %ctx, ptr %base, i64 0, i64 %n)
  ret void
setup:
  call void @rt.flush()
  %tasks = alloca [$WORKERS x %task]
  %failure = alloca %failure
  store i8 0, ptr %failure
  %jobs = alloca [$WORKERS x %range], align 64
  %ids = alloca [$WORKERS x i64]
  %running = alloca [$WORKERS x i1]
  %stride = udiv i64 %n, %count
  %extra = urem i64 %n, %count
  %a = insertvalue %range poison, ptr %kernel, 0
  %b = insertvalue %range %a, ptr %ctx, 1
  %c = insertvalue %range %b, ptr %base, 2
  br label %launch
launch:
  %k = phi i64 [0, %setup], [%next, %step]
  %lo = phi i64 [0, %setup], [%hi, %step]
  %next = add i64 %k, 1
  %more = icmp ult i64 %k, %extra
  %inc = zext i1 %more to i64
  %end = add i64 %lo, %stride
  %hi = add i64 %end, %inc
  %d = insertvalue %range %c, i64 %lo, 3
  %e = insertvalue %range %d, i64 %hi, 4
  %item = getelementptr %range, ptr %jobs, i64 %k
  store %range %e, ptr %item
  %task = call ptr @rt.task(ptr %tasks, i64 %k, ptr @rt.range, ptr %item, ptr %failure)
  %last = icmp eq i64 %next, %count
  br i1 %last, label %local, label %spawn
spawn:
  %tid = getelementptr i64, ptr %ids, i64 %k
  %status = call i32 @pthread_create(ptr %tid, ptr null, ptr @rt.dispatch, ptr %task)
  %started = icmp eq i32 %status, 0
  %active = getelementptr i1, ptr %running, i64 %k
  store i1 %started, ptr %active
  br i1 %started, label %step, label %fallback
fallback:
  call ptr @rt.dispatch(ptr %task)
  br label %step
step:
  br label %launch
local:
  call ptr @rt.dispatch(ptr %task)
  br label %wait
wait:
  %i = phi i64 [0, %local], [%j, %advance]
  %flag = getelementptr i1, ptr %running, i64 %i
  %started_ok = load i1, ptr %flag
  br i1 %started_ok, label %join, label %advance
join:
  %idp = getelementptr i64, ptr %ids, i64 %i
  %thread = load i64, ptr %idp
  %err = call i32 @pthread_join(i64 %thread, ptr null)
  %ok = icmp eq i32 %err, 0
  call void @rt.require(i1 %ok, %slice $IO)
  br label %advance
advance:
  %j = add i64 %i, 1
  %all = icmp eq i64 %j, %k
  br i1 %all, label %joined, label %wait
joined:
  call void @rt.joined(ptr %failure)
  br label %done
done:
  ret void
}

define internal i64 @rt.file_size(i64 %descriptor) {
  %fd = call i32 @rt.fd(i64 %descriptor)
  %st = alloca [$STAT_BYTES x i8], align 16
  %status = call i32 @$FSTAT_FN(i32 %fd, ptr %st)
  %valid = icmp eq i32 %status, 0
  br i1 %valid, label %inspect, label %fail
inspect:
  %mp = getelementptr i8, ptr %st, i64 $MODE_AT
  %mode = load i$MODE_BITS, ptr %mp
  %kind = and i$MODE_BITS %mode, $MASK
  %regular = icmp eq i$MODE_BITS %kind, $REG
  %sp = getelementptr i8, ptr %st, i64 $SIZE_AT
  %len = load i64, ptr %sp
  %result = select i1 %regular, i64 %len, i64 -1
  ret i64 %result
fail:
  ret i64 -1
}

; Read through short transfers, stop at EOF. The descriptor cursor stays put.
define internal %slice @rt.read_at(i64 %descriptor, i64 %offset, i64 %size) {
entry:
  %fd = call i32 @rt.fd(i64 %descriptor)
  %positive = icmp sgt i64 %size, 0
  %limit = sub i64 9223372036854775807, %size
  %fits = icmp ule i64 %offset, %limit
  %ok = and i1 %positive, %fits
  call void @rt.require(i1 %ok, %slice $SIZE)
  %data = call ptr @rt.aligned(i64 %size)
  br label %loop
loop:
  %i = phi i64 [0, %entry], [%next, %progress], [%i, %retry]
  %pos = add i64 %offset, %i
  %p = getelementptr i8, ptr %data, i64 %i
  %left = sub i64 %size, %i
  %got = call i64 @pread(i32 %fd, ptr %p, i64 %left, i64 %pos)
  %bad = icmp slt i64 %got, 0
  br i1 %bad, label %retry, label %progress
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %loop, label %error
error:
  call void @rt.free(ptr %data)
  ret %slice zeroinitializer
progress:
  %next = add i64 %i, %got
  %eof = icmp eq i64 %got, 0
  %full = icmp eq i64 %next, %size
  %done = or i1 %eof, %full
  br i1 %done, label %finish, label %loop
finish:
  %s = call %slice @rt.owned(ptr %data, i64 %next, i64 %size, i1 false)
  ret %slice %s
}

; POSIX paths and environment strings. Never let a NUL silently truncate
; an argument. The owner of each non-null temporary calls free.
declare ptr @getenv(ptr)
declare ptr @getcwd(ptr, i64)
declare i32 @clock_gettime(i32, ptr)
declare i32 @nanosleep(ptr, ptr)
declare i32 @$STAT_FN(ptr, ptr)
declare i32 @mkdir(ptr, i$MODE_BITS zeroext)
declare i32 @remove(ptr)
declare i32 @rename(ptr, ptr)
declare ptr @$OPENDIR_FN(ptr)
declare ptr @$READDIR_FN(ptr)
declare i32 @closedir(ptr)
declare i64 @send(i32, ptr, i64, i32)

define internal ptr @rt.cstring(%slice %s) {
  %p = extractvalue %slice %s, 0
  %n = extractvalue %slice %s, 1
  %size = add i64 %n, 1
  %copy = call ptr @rt.buffer(i64 %size, i64 1)
  call void @llvm.memcpy.p0.p0.i64(ptr %copy, ptr %p, i64 %n, i1 false)
  %len = call i64 @strlen(ptr %copy)
  %valid = icmp eq i64 %len, %n
  br i1 %valid, label %done, label %bad
bad:
  call void @rt.free(ptr %copy)
  ret ptr null
done:
  ret ptr %copy
}

define internal %slice @rt.os_getenv(%slice %name) {
  %key = call ptr @rt.cstring(%slice %name)
  %valid = icmp ne ptr %key, null
  br i1 %valid, label %lookup, label %none
lookup:
  %value = call ptr @getenv(ptr %key)
  call void @rt.free(ptr %key)
  %ok = icmp ne ptr %value, null
  br i1 %ok, label %copy, label %none
copy:
  %size = call i64 @strlen(ptr %value)
  %p = call ptr @rt.aligned(i64 %size)
  call void @llvm.memcpy.p0.p0.i64(ptr %p, ptr %value, i64 %size, i1 false)
  %out = call %slice @rt.owned(ptr %p, i64 %size, i64 %size, i1 false)
  ret %slice %out
none:
  ret %slice zeroinitializer
}

define internal %slice @rt.os_cwd() {
  br label %again
again:
  %p = call ptr @getcwd(ptr null, i64 0)
  %bad = icmp eq ptr %p, null
  br i1 %bad, label %retry, label %found
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %again, label %none
none:
  ret %slice zeroinitializer
found:
  call void @rt.track(ptr %p, i64 0)
  %n = call i64 @strlen(ptr %p)
  %s = call %slice @rt.owned(ptr %p, i64 %n, i64 %n, i1 false)
  ret %slice %s
}

%timespec = type { i64, i64 }
define internal i64 @rt.os_clock(i1 %mono) {
  %buf = alloca %timespec
  %id = select i1 %mono, i32 $MONO_ID, i32 $REAL_ID
  %status = call i32 @clock_gettime(i32 %id, ptr %buf)
  %ok = icmp eq i32 %status, 0
  call void @rt.require(i1 %ok, %slice $IO)
  %pair = load %timespec, ptr %buf
  %sec = extractvalue %timespec %pair, 0
  %ns = extractvalue %timespec %pair, 1
  %scale = select i1 %mono, i64 1000000000, i64 1000
  %ms = udiv i64 %ns, 1000000
  %frac = select i1 %mono, i64 %ns, i64 %ms
  %whole = mul i64 %sec, %scale
  %time = add i64 %whole, %frac
  ret i64 %time
}

define internal void @rt.os_sleep(i64 %ms) {
  %buf = alloca %timespec
  %sec = sdiv i64 %ms, 1000
  %rem = srem i64 %ms, 1000
  %ns = mul i64 %rem, 1000000
  %a = insertvalue %timespec poison, i64 %sec, 0
  %b = insertvalue %timespec %a, i64 %ns, 1
  store %timespec %b, ptr %buf
  br label %sleep
sleep:
  %status = call i32 @nanosleep(ptr %buf, ptr %buf)
  %ok = icmp eq i32 %status, 0
  br i1 %ok, label %done, label %retry
retry:
  %intr = call i1 @rt.interrupted()
  call void @rt.require(i1 %intr, %slice $IO)
  br label %sleep
done:
  ret void
}

define internal void @rt.os_exit(i64 %code) noreturn {
  br i1 $LIB, label %trap, label %exit
trap:
  call void @rt.die(%slice $PROCESS_EXIT)
  unreachable
exit:
  call void @rt.flush()
  %n = trunc i64 %code to i32
  call void @exit(i32 %n)
  unreachable
}

define internal i64 @rt.os_stat(%slice %path) {
  %buf = alloca [$STAT_BYTES x i8], align 16
  %p = call ptr @rt.cstring(%slice %path)
  %valid = icmp ne ptr %p, null
  br i1 %valid, label %stat, label %fail
stat:
  %status = call i32 @$STAT_FN(ptr %p, ptr %buf)
  %ok = icmp eq i32 %status, 0
  br i1 %ok, label %inspect, label %retry
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %stat, label %release
release:
  call void @rt.free(ptr %p)
  br label %fail
fail:
  ret i64 -1
inspect:
  call void @rt.free(ptr %p)
  %mp = getelementptr i8, ptr %buf, i64 $MODE_AT
  %mode = load i$MODE_BITS, ptr %mp
  %kind = and i$MODE_BITS %mode, $MASK
  %reg = icmp eq i$MODE_BITS %kind, $REG
  %dir = icmp eq i$MODE_BITS %kind, $DIRECTORY
  %file = zext i1 %reg to i64
  %result = select i1 %dir, i64 2, i64 %file
  ret i64 %result
}

define internal i64 @rt.os_mkdir(%slice %path) {
  %p = call ptr @rt.cstring(%slice %path)
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %attempt, label %error
attempt:
  %status = call i32 @mkdir(ptr %p, i$MODE_BITS zeroext 511)
  %bad = icmp slt i32 %status, 0
  br i1 %bad, label %retry, label %done
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %attempt, label %done
done:
  call void @rt.free(ptr %p)
  %result = sext i32 %status to i64
  ret i64 %result
error:
  ret i64 -1
}

define internal i64 @rt.os_remove(%slice %path) {
  %p = call ptr @rt.cstring(%slice %path)
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %attempt, label %error
attempt:
  %status = call i32 @remove(ptr %p)
  %bad = icmp slt i32 %status, 0
  br i1 %bad, label %retry, label %done
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %attempt, label %done
done:
  call void @rt.free(ptr %p)
  %result = sext i32 %status to i64
  ret i64 %result
error:
  ret i64 -1
}

define internal i64 @rt.os_rename(%slice %src, %slice %dst) {
entry:
  %a = call ptr @rt.cstring(%slice %src)
  %b = call ptr @rt.cstring(%slice %dst)
  %aa = icmp ne ptr %a, null
  %bb = icmp ne ptr %b, null
  %ok = and i1 %aa, %bb
  br i1 %ok, label %attempt, label %done
attempt:
  %status = call i32 @rename(ptr %a, ptr %b)
  %bad = icmp slt i32 %status, 0
  br i1 %bad, label %retry, label %done
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %attempt, label %done
done:
  %rc = phi i32 [-1, %entry], [%status, %retry], [%status, %attempt]
  call void @rt.free(ptr %a)
  call void @rt.free(ptr %b)
  %result = sext i32 %rc to i64
  ret i64 %result
}

define internal %slice @rt.os_entries(%slice %path) {
  %p = call ptr @rt.cstring(%slice %path)
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %open, label %fail
open:
  %dir = call ptr @$OPENDIR_FN(ptr %p)
  %bad = icmp eq ptr %dir, null
  br i1 %bad, label %retry, label %start
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %open, label %error
error:
  call void @rt.free(ptr %p)
  br label %fail
start:
  call void @rt.free(ptr %p)
  call void @rt.track(ptr %dir, i64 -2)
  %errno = call ptr @$ERRNO_FN()
  br label %next
next:
  %list = phi %slice [{ptr @rt.empty, i64 0, ptr null}, %start], [%new, %append], [%list, %check]
  store i32 0, ptr %errno
  %ent = call ptr @$READDIR_FN(ptr %dir)
  %end = icmp eq ptr %ent, null
  br i1 %end, label %check, label %append
append:
  %name = getelementptr i8, ptr %ent, i64 $NAME_OFFSET
  %len = call i64 @strlen(ptr %name)
  %size = add i64 %len, 1
  %a = insertvalue %slice zeroinitializer, ptr %name, 0
  %s = insertvalue %slice %a, i64 %size, 1
  %new = call %slice @rt.concat(%slice %list, %slice %s)
  br label %next
check:
  %err = load i32, ptr %errno
  %again = icmp eq i32 %err, $INTR
  br i1 %again, label %next, label %finish
finish:
  call void @rt.forget(ptr %dir)
  %close = call i32 @closedir(ptr %dir)
  %errors = or i32 %err, %close
  %success = icmp eq i32 %errors, 0
  br i1 %success, label %done, label %discard
discard:
  call void @rt.release(%slice %list)
  br label %fail
fail:
  ret %slice zeroinitializer
done:
  ret %slice %list
}

; Write through short transfers, returning -1 on failure. Suppress SIGPIPE
; on the socket operation without changing the caller's signal handlers.
define internal i64 @rt.transfer(i32 %fd, %slice %s, i1 %socket) {
entry:
  %data = extractvalue %slice %s, 0
  %n = extractvalue %slice %s, 1
  br label %test
test:
  %i = phi i64 [0, %entry], [%next, %progress], [%i, %retry]
  %done = icmp eq i64 %i, %n
  br i1 %done, label %finish, label %write
write:
  %at = getelementptr i8, ptr %data, i64 %i
  %remaining = sub i64 %n, %i
  %big = icmp ugt i64 %remaining, 1048576
  %left = select i1 %big, i64 1048576, i64 %remaining
  br i1 %socket, label %tcp, label %file
tcp:
  %sent = call i64 @send(i32 %fd, ptr %at, i64 %left, i32 $SEND_FLAGS)
  br label %check
file:
  %written = call i64 @write(i32 %fd, ptr %at, i64 %left)
  br label %check
check:
  %got = phi i64 [%sent, %tcp], [%written, %file]
  %bad = icmp slt i64 %got, 0
  br i1 %bad, label %retry, label %progress
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %test, label %error
progress:
  %next = add i64 %i, %got
  %stuck = icmp eq i64 %got, 0
  br i1 %stuck, label %error, label %test
error:
  ret i64 -1
finish:
  ret i64 %n
}

define internal i64 @rt.os_store(%slice %path, %slice %s, i1 %append) {
  call void @rt.flush()
  ; O_TRUNC can invalidate the source of write_file(p, read_file(p)),
  ; including aliases through hard links. Snapshot mapped inputs first.
  %owner = extractvalue %slice %s, 2
  %borrowed = icmp eq ptr %owner, null
  %direct = or i1 %borrowed, %append
  br i1 %direct, label %store, label %check
check:
  %mp = getelementptr %storage, ptr %owner, i32 0, i32 3
  %mapped = load i1, ptr %mp
  br i1 %mapped, label %snapshot, label %store
snapshot:
  %copy = call %slice @rt.concat(%slice {ptr @rt.empty, i64 0, ptr null}, %slice %s)
  %written = call i64 @rt.store_file(%slice %path, %slice %copy, i1 false, i1 false)
  call void @rt.release(%slice %copy)
  ret i64 %written
store:
  %n = call i64 @rt.store_file(%slice %path, %slice %s, i1 %append, i1 false)
  ret i64 %n
}

declare i32 @fsync(i32)

define internal i64 @rt.os_sync(i64 %descriptor) {
  %valid = icmp ule i64 %descriptor, 2147483647
  %fd = trunc i64 %descriptor to i32
  br i1 %valid, label %sync, label %error
sync:
  %rc = call i32 @fsync(i32 %fd)
  %ok = icmp eq i32 %rc, 0
  br i1 %ok, label %done, label %retry
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %sync, label %error
error:
  ret i64 -1
done:
  ret i64 0
}

; Durable writes append or create exclusively. Neither truncates mapped inputs.
define internal i64 @rt.os_store_sync(%slice %path, %slice %s, i1 %append) {
  call void @rt.flush()
  %n = call i64 @rt.store_file(%slice %path, %slice %s, i1 %append, i1 true)
  ret i64 %n
}

define internal i64 @rt.store_file(%slice %path, %slice %s, i1 %append, i1 %durable) {
  %p = call ptr @rt.cstring(%slice %path)
  %ok = icmp ne ptr %p, null
  %create = select i1 %durable, i32 $NEW_FLAGS, i32 $TRUNC_FLAGS
  %flags = select i1 %append, i32 $APPEND_FLAGS, i32 %create
  br i1 %ok, label %open, label %fail
open:
  %fd = call i32 (ptr, i32, ...) @open(ptr %p, i32 %flags, i32 438)
  %bad = icmp slt i32 %fd, 0
  br i1 %bad, label %retry, label %write
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %open, label %error
error:
  call void @rt.free(ptr %p)
  br label %fail
write:
  call void @rt.free(ptr %p)
  %n = call i64 @rt.transfer(i32 %fd, %slice %s, i1 false)
  br i1 %durable, label %sync, label %finish
sync:
  %wide = sext i32 %fd to i64
  %rc = call i64 @rt.os_sync(i64 %wide)
  br label %finish
finish:
  %synced = phi i64 [0, %write], [%rc, %sync]
  %status = call i32 @rt.close(i32 %fd)
  %closed = icmp eq i32 %status, 0
  %stable = icmp eq i64 %synced, 0
  %success = and i1 %closed, %stable
  br i1 %success, label %done, label %fail
fail:
  ret i64 -1
done:
  ret i64 %n
}

; Blocking TCP, with addrinfo layout and socket constants from the host.
declare i32 @getaddrinfo(ptr, ptr, ptr, ptr)
declare void @freeaddrinfo(ptr)
declare i32 @socket(i32, i32, i32)
declare i32 @setsockopt(i32, i32, i32, ptr, i32)
declare i32 @bind(i32, ptr, i32)
declare i32 @listen(i32, i32)
declare i32 @connect(i32, ptr, i32)
declare i32 @getsockname(i32, ptr, ptr)
declare i32 @accept(i32, ptr, ptr)
@rt.fmt.port = private constant [3 x i8] c"%u\00"
@rt.one = private constant i32 1

; Older Darwin SDKs use a per-socket option instead of a send flag.
define internal i1 @rt.no_sigpipe(i32 %fd) {
  %needed = icmp ne i32 $PIPE_OPTION, 0
  br i1 %needed, label %set, label %done
set:
  %rc = call i32 @setsockopt(i32 %fd, i32 $SOCKET_LEVEL, i32 $PIPE_OPTION, ptr @rt.one, i32 4)
  %ok = icmp eq i32 %rc, 0
  br i1 %ok, label %done, label %retry
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %set, label %fail
fail:
  ret i1 false
done:
  ret i1 true
}

define internal i64 @rt.os_socket(%slice %host, i64 %port, i1 %server) {
  %fd = call i64 @rt.socket(%slice %host, i64 %port, i1 %server, i1 false)
  ret i64 %fd
}
define internal i64 @rt.socket(%slice %host, i64 %port, i1 %server, i1 %shared) {
  call void @rt.flush()
  %valid = icmp ule i64 %port, 65535
  br i1 %valid, label %prepare, label %fail
prepare:
  %p = call ptr @rt.cstring(%slice %host)
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %setup, label %fail
setup:
  %service = alloca [6 x i8]
  %num = trunc i64 %port to i32
  call i32 (ptr, i64, ptr, ...) @snprintf(ptr %service, i64 6, ptr @rt.fmt.port, i32 %num)
  %hints = alloca [$AI_BYTES x i8], align 8
  call void @llvm.memset.p0.i64(ptr %hints, i8 0, i64 $AI_BYTES, i1 false)
  %type = getelementptr i8, ptr %hints, i64 $AI_TYPE
  store i32 $STREAM_TYPE, ptr %type
  %head = alloca ptr
  br label %resolve
resolve:
  %rc = call i32 @getaddrinfo(ptr %p, ptr %service, ptr %hints, ptr %head)
  %system = icmp eq i32 %rc, $GAI_SYSTEM
  br i1 %system, label %retry, label %resolved
retry:
  %intr = call i1 @rt.interrupted()
  br i1 %intr, label %resolve, label %resolved
resolved:
  call void @rt.free(ptr %p)
  %found = icmp eq i32 %rc, 0
  br i1 %found, label %start, label %fail
start:
  %first = load ptr, ptr %head
  br label %candidate
candidate:
  %ai = phi ptr [%first, %start], [%next, %advance]
  %fp = getelementptr i8, ptr %ai, i64 $AI_FAMILY
  %family = load i32, ptr %fp
  %lp = getelementptr i8, ptr %ai, i64 $AI_LENGTH
  %len = load i32, ptr %lp
  %ap = getelementptr i8, ptr %ai, i64 $AI_ADDRESS
  %addr = load ptr, ptr %ap
  br label %create
create:
  %fd = call i32 @socket(i32 %family, i32 $STREAM_TYPE, i32 0)
  %bad = icmp slt i32 %fd, 0
  br i1 %bad, label %retry_create, label %choose
retry_create:
  %again = call i1 @rt.interrupted()
  br i1 %again, label %create, label %advance
choose:
  %safe = call i1 @rt.no_sigpipe(i32 %fd)
  br i1 %safe, label %configure, label %discard
configure:
  br i1 %server, label %reuse, label %connect
reuse:
  %opt = call i32 @setsockopt(i32 %fd, i32 $SOCKET_LEVEL, i32 $REUSE_ADDR, ptr @rt.one, i32 4)
  %set = icmp eq i32 %opt, 0
  br i1 %set, label %sharing, label %discard
sharing:
  br i1 %shared, label %reuseport, label %bind
reuseport:
  %group = call i32 @setsockopt(i32 %fd, i32 $SOCKET_LEVEL, i32 $REUSE_PORT, ptr @rt.one, i32 4)
  %member = icmp eq i32 %group, 0
  br i1 %member, label %bind, label %discard
bind:
  %b = call i32 @bind(i32 %fd, ptr %addr, i32 %len)
  %bound = icmp eq i32 %b, 0
  br i1 %bound, label %listen, label %discard
listen:
  %l = call i32 @listen(i32 %fd, i32 128)
  %listening = icmp eq i32 %l, 0
  br i1 %listening, label %success, label %discard
connect:
  %c = call i32 @connect(i32 %fd, ptr %addr, i32 %len)
  %connected = icmp eq i32 %c, 0
  br i1 %connected, label %success, label %discard
discard:
  ; An interrupted connect may still be in progress. Retry on a new socket.
  %restart = call i1 @rt.interrupted()
  call i32 @rt.close(i32 %fd)
  br i1 %restart, label %create, label %advance
advance:
  %np = getelementptr i8, ptr %ai, i64 $AI_NEXT
  %next = load ptr, ptr %np
  %more = icmp ne ptr %next, null
  br i1 %more, label %candidate, label %exhausted
exhausted:
  call void @freeaddrinfo(ptr %first)
  br label %fail
success:
  call void @freeaddrinfo(ptr %first)
  call void @rt.track_fd(i32 %fd)
  %result = zext i32 %fd to i64
  ret i64 %result
fail:
  ret i64 -1
}

define internal i64 @rt.os_accept(i64 %descriptor) {
  call void @rt.flush()
  %valid = icmp ule i64 %descriptor, 2147483647
  %fd = trunc i64 %descriptor to i32
  br i1 %valid, label %accept, label %fail
accept:
  %client = call i32 @accept(i32 %fd, ptr null, ptr null)
  %bad = icmp slt i32 %client, 0
  br i1 %bad, label %retry, label %done
retry:
  %again = call i1 @rt.interrupted()
  br i1 %again, label %accept, label %fail
done:
  %safe = call i1 @rt.no_sigpipe(i32 %client)
  br i1 %safe, label %ready, label %discard
discard:
  call i32 @rt.close(i32 %client)
  br label %fail
ready:
  call void @rt.track_fd(i32 %client)
  %result = zext i32 %client to i64
  ret i64 %result
fail:
  ret i64 -1
}

define internal i64 @rt.os_port(i64 %descriptor) {
  %storage = alloca [$ADDR_BYTES x i8], align 8
  %size = alloca i32
  %valid = icmp ule i64 %descriptor, 2147483647
  %fd = trunc i64 %descriptor to i32
  br i1 %valid, label %name, label %fail
name:
  store i32 $ADDR_BYTES, ptr %size
  %status = call i32 @getsockname(i32 %fd, ptr %storage, ptr %size)
  %bad = icmp ne i32 %status, 0
  br i1 %bad, label %retry, label %check
retry:
  %again = call i1 @rt.interrupted()
  br i1 %again, label %name, label %fail
check:
  %actual = load i32, ptr %size
  %fits = icmp uge i32 %actual, add (i32 $PORT_OFFSET, i32 2)
  br i1 %fits, label %decode, label %fail
decode:
  %p = getelementptr i8, ptr %storage, i64 $PORT_OFFSET
  %q = getelementptr i8, ptr %p, i64 1
  %a = load i8, ptr %p
  %b = load i8, ptr %q
  %hi = zext i8 %a to i64
  %lo = zext i8 %b to i64
  %shift = shl i64 %hi, 8
  %port = or i64 %shift, %lo
  ret i64 %port
fail:
  ret i64 -1
}

define internal i64 @rt.os_send(i64 %descriptor, %slice %s) {
  call void @rt.flush()
  %valid = icmp ule i64 %descriptor, 2147483647
  br i1 %valid, label %send, label %fail
send:
  %fd = trunc i64 %descriptor to i32
  %result = call i64 @rt.transfer(i32 %fd, %slice %s, i1 true)
  ret i64 %result
fail:
  ret i64 -1
}

; Never retry close on a descriptor that may already have been reused.
define internal i64 @rt.os_close(i64 %descriptor) {
  %valid = icmp ule i64 %descriptor, 2147483647
  br i1 %valid, label %close, label %fail
close:
  %fd = trunc i64 %descriptor to i32
  %rc = call i32 @rt.close(i32 %fd)
  %result = sext i32 %rc to i64
  ret i64 %result
fail:
  ret i64 -1
}

; Keep TLS references inside the owning object on both ELF and Mach-O.
define internal ptr @rt.last_error() {
  %failed = load i1, ptr @rt.failed
  %message = select i1 %failed, ptr @rt.error, ptr null
  ret ptr %message
}

; begin subprocess
declare ptr @sdp_run(ptr, i64, ptr, i64, i64, ptr, ptr, i64, ptr, i64)
define internal %slice @rt.os_run(%slice %program, %vec %args, i64 %timeout) {
  %out = call %slice @rt.run_impl(%slice %program, %vec %args, i64 %timeout, ptr null, i64 0, %vec zeroinitializer)
  ret %slice %out
}

define internal %slice @rt.os_run_clean(%slice %program, %vec %args, i64 %timeout, %slice %dir) {
  %cwd = extractvalue %slice %dir, 0
  %len = extractvalue %slice %dir, 1
  %bad = icmp eq ptr %cwd, null
  br i1 %bad, label %error, label %exec
error:
  ret %slice zeroinitializer
exec:
  %out = call %slice @rt.run_impl(%slice %program, %vec %args, i64 %timeout, ptr %cwd, i64 %len, %vec zeroinitializer)
  ret %slice %out
}

define internal %slice @rt.os_run_service(%slice %program, %vec %args, i64 %timeout, %slice %dir, %vec %service) {
  %cwd = extractvalue %slice %dir, 0
  %len = extractvalue %slice %dir, 1
  %out = call %slice @rt.run_impl(%slice %program, %vec %args, i64 %timeout, ptr %cwd, i64 %len, %vec %service)
  ret %slice %out
}

define internal %slice @rt.run_impl(%slice %program, %vec %args, i64 %timeout, ptr %cwd, i64 %cwd_len, %vec %service) {
  %helper = extractvalue %vec %service, 0
  %count = extractvalue %vec %service, 1
  %path = extractvalue %slice %program, 0
  %len = extractvalue %slice %program, 1
  %argv = extractvalue %vec %args, 0
  %argc = extractvalue %vec %args, 1
  %size = alloca i64
  %data = call ptr @sdp_run(ptr %path, i64 %len, ptr %argv, i64 %argc, i64 %timeout, ptr %size, ptr %cwd, i64 %cwd_len, ptr %helper, i64 %count)
  %n = load i64, ptr %size
  %failed = icmp eq ptr %data, null
  br i1 %failed, label %error, label %ok
error:
  %limited = icmp eq i64 %n, -2
  %code = zext i1 %limited to i64
  %tag = insertvalue %slice {ptr @rt.empty, i64 0, ptr null}, i64 %code, 1
  ret %slice %tag
ok:
  call void @rt.track(ptr %data, i64 0)
  %result = call %slice @rt.owned(ptr %data, i64 %n, i64 %n, i1 false)
  ret %slice %result
}
; end subprocess

; Forward byte expansion. Caller establishes 0 < distance <= first <= end <= len.
; Only disjoint segments reach memcpy. Seed small periods by doubling before
; taking unaligned vector steps, without reading or writing past the match.
define internal void @rt.copy.match(ptr %data, i64 %first, i64 %end, i64 %distance) alwaysinline {
entry:
  %n = sub i64 %end, %first
  %dst = getelementptr i8, ptr %data, i64 %first
  %origin = sub i64 %first, %distance
  %src = getelementptr i8, ptr %data, i64 %origin
  %one = icmp eq i64 %distance, 1
  br i1 %one, label %fill, label %check
fill:
  %byte = load i8, ptr %src, align 1
  call void @llvm.memset.p0.i64(ptr %dst, i8 %byte, i64 %n, i1 false)
  ret void
check:
  %out = phi ptr [ %dst, %entry ], [ %advanced, %seed ]
  %left = phi i64 [ %n, %entry ], [ %remaining, %seed ]
  %width = phi i64 [ %distance, %entry ], [ %double, %seed ]
  %apart = icmp ule i64 %left, %width
  br i1 %apart, label %bulk, label %overlap
bulk:
  ; Cover 4..16 bytes with four words. All reads are in history.
  %off = sub i64 %left, 4
  %short = icmp ule i64 %off, 12
  br i1 %short, label %words, label %standard
words:
  ; Place the middle words ceil(off/3) from each end. For off in
  ; 0..12 the maximum gap is four and both offsets stay in range.
  %plus = add i64 %off, 2
  %prod = mul i64 %plus, 171
  %midA = lshr i64 %prod, 9
  %midB = sub i64 %off, %midA
  %s1 = getelementptr i8, ptr %src, i64 %midA
  %s2 = getelementptr i8, ptr %src, i64 %midB
  %s3 = getelementptr i8, ptr %src, i64 %off
  %d1 = getelementptr i8, ptr %out, i64 %midA
  %d2 = getelementptr i8, ptr %out, i64 %midB
  %d3 = getelementptr i8, ptr %out, i64 %off
  %v0 = load i32, ptr %src, align 1
  %v1 = load i32, ptr %s1, align 1
  %v2 = load i32, ptr %s2, align 1
  %v3 = load i32, ptr %s3, align 1
  store i32 %v0, ptr %out, align 1
  store i32 %v1, ptr %d1, align 1
  store i32 %v2, ptr %d2, align 1
  store i32 %v3, ptr %d3, align 1
  ret void
standard:
  call void @llvm.memcpy.p0.p0.i64(ptr %out, ptr %src, i64 %left, i1 false)
  ret void
overlap:
  %small = icmp ult i64 %width, 16
  br i1 %small, label %seed, label %chunks
seed:
  call void @llvm.memcpy.p0.p0.i64(ptr %out, ptr %src, i64 %width, i1 false)
  %advanced = getelementptr i8, ptr %out, i64 %width
  %remaining = sub i64 %left, %width
  %double = shl i64 %width, 1
  br label %check
chunks:
  %i = phi i64 [ 0, %overlap ], [ %next, %chunks ]
  %p = getelementptr i8, ptr %src, i64 %i
  %q = getelementptr i8, ptr %out, i64 %i
  %v = load <16 x i8>, ptr %p, align 1
  store <16 x i8> %v, ptr %q, align 1
  %next = add i64 %i, 16
  %tail = sub i64 %left, %next
  %more = icmp uge i64 %tail, 16
  br i1 %more, label %chunks, label %finish
finish:
  %a = getelementptr i8, ptr %src, i64 %next
  %b = getelementptr i8, ptr %out, i64 %next
  call void @llvm.memcpy.p0.p0.i64(ptr %b, ptr %a, i64 %tail, i1 false)
  ret void
}
