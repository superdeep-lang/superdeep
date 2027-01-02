; Freestanding wasm32. The binding copies results out before resetting the
; arena. Keep all size math wide until both multiplication and growth fit.
%slice = type { ptr, i64, ptr }
%vec = type { ptr, i64, i64 }
@rt.empty = internal global i8 0
@__heap_base = external global i8
@cursor = internal global ptr @__heap_base
@message = internal global %slice zeroinitializer
@length = internal global i32 0
declare i32 @llvm.wasm.memory.size.i32(i32)
declare i32 @llvm.wasm.memory.grow.i32(i32, i32)
declare void @llvm.trap() noreturn
declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1 immarg)
declare void @llvm.memset.p0.i64(ptr, i8, i64, i1 immarg)
declare double @llvm.sqrt.f64(double)
declare float @llvm.sqrt.f32(float)
declare i16 @llvm.cttz.i16(i16, i1 immarg)
declare i1 @llvm.vector.reduce.or.v16i1(<16 x i1>)

define void @reset() "wasm-export-name"="sdeep_reset" {
  store ptr @__heap_base, ptr @cursor
  store %slice zeroinitializer, ptr @message
  ret void
}
define ptr @error() "wasm-export-name"="sdeep_error" {
  %p = load ptr, ptr @message
  ret ptr %p
}
define i32 @error_len() "wasm-export-name"="sdeep_error_len" {
  %s = load %slice, ptr @message
  %len = extractvalue %slice %s, 1
  %n = trunc i64 %len to i32
  ret i32 %n
}
define i32 @result_len() "wasm-export-name"="sdeep_length" {
  %n = load i32, ptr @length
  ret i32 %n
}
define internal void @rt.die(%slice %s) cold noreturn {
  store %slice %s, ptr @message
  call void @llvm.trap()
  unreachable
}
define ptr @alloc(i32 %n) "wasm-export-name"="sdeep_alloc" {
  %size = zext i32 %n to i64
  %p = call ptr @rt.aligned(i64 %size)
  ret ptr %p
}
define internal ptr @rt.aligned(i64 %n) {
entry:
  %ok = icmp ule i64 %n, 2147483647
  call void @rt.require(i1 %ok, %slice $SIZE)
  %start = load ptr, ptr @cursor
  %addr = ptrtoint ptr %start to i64
  %end = add i64 %addr, %n
  %high = add i64 %end, 15
  %next = and i64 %high, -16
  %fits = icmp ule i64 %next, 2147483647
  call void @rt.require(i1 %fits, %slice $OOM)
  %round = add i64 %next, 65535
  %wide = lshr i64 %round, 16
  %pages = trunc i64 %wide to i32
  %size = call i32 @llvm.wasm.memory.size.i32(i32 0)
  %need = icmp ugt i32 %pages, %size
  br i1 %need, label %grow, label %done
grow:
  %extra = sub i32 %pages, %size
  %old = call i32 @llvm.wasm.memory.grow.i32(i32 0, i32 %extra)
  %grew = icmp ne i32 %old, -1
  call void @rt.require(i1 %grew, %slice $OOM)
  br label %done
done:
  %ptr = inttoptr i64 %next to ptr
  store ptr %ptr, ptr @cursor
  ret ptr %start
}
define internal ptr @rt.buffer(i64 %n, i64 %stride) {
  %limit = udiv i64 2147483647, %stride
  %valid = icmp ule i64 %n, %limit
  call void @rt.require(i1 %valid, %slice $SIZE)
  %size = mul i64 %n, %stride
  %p = call ptr @rt.aligned(i64 %size)
  call void @llvm.memset.p0.i64(ptr %p, i8 0, i64 %size, i1 false)
  ret ptr %p
}
define internal ptr @rt.arena.alloc(ptr %head, i64 %n, i64 %stride) {
  %p = call ptr @rt.buffer(i64 %n, i64 %stride)
  ret ptr %p
}
define internal void @rt.arena.drop(ptr %p) { ret void }
define internal void @rt.free(ptr %p) { ret void }
define internal void @rt.release(%slice %s) { ret void }
define internal void @rt.retain(%slice %s) { ret void }
define internal void @rt.vec.dispose(ptr %p, i64 %raw, i64 %stride) { ret void }

define internal void @rt.vec.resize(ptr %desc, i64 %stride, i64 %want) {
  %lp = getelementptr %vec, ptr %desc, i32 0, i32 1
  %len = load i64, ptr %lp
  %grow = icmp ugt i64 %want, %len
  br i1 %grow, label %extend, label %done
extend:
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
define internal %slice @rt.concat(%slice %midA, %slice %b) {
  %x = extractvalue %slice %midA, 0
  %m = extractvalue %slice %midA, 1
  %y = extractvalue %slice %b, 0
  %n = extractvalue %slice %b, 1
  %size = add i64 %m, %n
  %p = call ptr @rt.aligned(i64 %size)
  call void @llvm.memcpy.p0.p0.i64(ptr %p, ptr %x, i64 %m, i1 false)
  %q = getelementptr i8, ptr %p, i64 %m
  call void @llvm.memcpy.p0.p0.i64(ptr %q, ptr %y, i64 %n, i1 false)
  %r = insertvalue %slice zeroinitializer, ptr %p, 0
  %result = insertvalue %slice %r, i64 %size, 1
  ret %slice %result
}

define internal i32 @memcmp(ptr %midA, ptr %b, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [0, %entry], [%next, %compare]
  %done = icmp eq i64 %i, %n
  br i1 %done, label %same, label %compare
compare:
  %p = getelementptr i8, ptr %midA, i64 %i
  %q = getelementptr i8, ptr %b, i64 %i
  %u = load i8, ptr %p
  %v = load i8, ptr %q
  %eq = icmp eq i8 %u, %v
  %next = add i64 %i, 1
  br i1 %eq, label %loop, label %diff
diff:
  %x = zext i8 %u to i32
  %y = zext i8 %v to i32
  %d = sub i32 %x, %y
  ret i32 %d
same:
  ret i32 0
}
define internal ptr @memchr(ptr %midA, i32 %c, i64 %n) {
entry:
  %byte = trunc i32 %c to i8
  br label %loop
loop:
  %i = phi i64 [0, %entry], [%next, %check]
  %done = icmp eq i64 %i, %n
  br i1 %done, label %none, label %check
check:
  %p = getelementptr i8, ptr %midA, i64 %i
  %u = load i8, ptr %p
  %eq = icmp eq i8 %u, %byte
  %next = add i64 %i, 1
  br i1 %eq, label %found, label %loop
found:
  ret ptr %p
none:
  ret ptr null
}
define internal void @rt.parallel(ptr %kernel, ptr %ctx, ptr %base, i64 %n, i1 %cpu_bound) {
  %any = icmp sgt i64 %n, 0
  br i1 %any, label %run, label %done
run:
  call void %kernel(ptr %ctx, ptr %base, i64 0, i64 %n)
  br label %done
done:
  ret void
}
define internal double @rt.float.slow(%slice %s) {
  ret double 0x7FF8000000000000
}
!2 = !{!"branch_weights", i32 10000, i32 1}

; Scale up to 18 significant digits in bounded chunks. This path has
; binary64 intermediate rounding. Non-finite conversions return None.
define internal double @rt.extended(%slice %text, i64 %mant, i64 %power, i1 %neg) {
entry:
  %mag = uitofp i64 %mant to double
  %negative = fneg double %mag
  %initial = select i1 %neg, double %negative, double %mag
  %divide = icmp slt i64 %power, 0
  %minus = sub i64 0, %power
  %abs = select i1 %divide, i64 %minus, i64 %power
  %far = icmp ugt i64 %abs, 350
  %limit = select i1 %far, i64 350, i64 %abs
  br label %loop
loop:
  %value = phi double [%initial, %entry], [%next, %loop]
  %left = phi i64 [%limit, %entry], [%rem, %loop]
  %big = icmp ugt i64 %left, 22
  %step = select i1 %big, i64 22, i64 %left
  %slot = getelementptr [23 x double], ptr @rt.pow10, i64 0, i64 %step
  %factor = load double, ptr %slot
  %prod = fmul double %value, %factor
  %quot = fdiv double %value, %factor
  %next = select i1 %divide, double %quot, double %prod
  %rem = sub i64 %left, %step
  br i1 %big, label %loop, label %done
done:
  %bits = bitcast double %next to i64
  %m = and i64 %bits, 9223372036854775807
  %finite = icmp ult i64 %m, 9218868437227405312
  %out = select i1 %finite, double %next, double 0x7FF8000000000000
  ret double %out
}

; All offsets have already passed the copy_match range checks. In Wasm
; they fit one word. Never read or clobber padding beyond the match.
declare void @llvm.memcpy.p0.p0.i32(ptr, ptr, i32, i1 immarg)
declare void @llvm.memset.p0.i32(ptr, i8, i32, i1 immarg)
define internal void @rt.copy.match(ptr %data, i64 %first, i64 %end, i64 %distance) alwaysinline {
entry:
  %at = trunc i64 %first to i32
  %stop = trunc i64 %end to i32
  %d = trunc i64 %distance to i32
  %n = sub i32 %stop, %at
  %dst = getelementptr i8, ptr %data, i32 %at
  %origin = sub i32 %at, %d
  %src = getelementptr i8, ptr %data, i32 %origin
  %apart = icmp ule i32 %n, %d
  br i1 %apart, label %bulk, label %slow
bulk:
  ; Cover 4..16 bytes with four words. All reads are in history.
  %off = sub i32 %n, 4
  %short = icmp ule i32 %off, 12
  br i1 %short, label %words, label %slow
words:
  ; Place the middle words ceil(off/3) from each end. For off in
  ; 0..12 the maximum gap is four and both offsets stay in range.
  %plus = add i32 %off, 2
  %prod = mul i32 %plus, 171
  %midA = lshr i32 %prod, 9
  %midB = sub i32 %off, %midA
  %s1 = getelementptr i8, ptr %src, i32 %midA
  %s2 = getelementptr i8, ptr %src, i32 %midB
  %s3 = getelementptr i8, ptr %src, i32 %off
  %d1 = getelementptr i8, ptr %dst, i32 %midA
  %d2 = getelementptr i8, ptr %dst, i32 %midB
  %d3 = getelementptr i8, ptr %dst, i32 %off
  %v0 = load i32, ptr %src, align 1
  %v1 = load i32, ptr %s1, align 1
  %v2 = load i32, ptr %s2, align 1
  %v3 = load i32, ptr %s3, align 1
  store i32 %v0, ptr %dst, align 1
  store i32 %v1, ptr %d1, align 1
  store i32 %v2, ptr %d2, align 1
  store i32 %v3, ptr %d3, align 1
  ret void
slow:
  call void @rt.copy.slow(ptr %dst, ptr %src, i32 %n, i32 %d)
  ret void
}
define internal void @rt.copy.slow(ptr %dst, ptr %src, i32 %n, i32 %d) noinline {
entry:
  %apart = icmp ule i32 %n, %d
  br i1 %apart, label %case16, label %repeat
case16:
  %short16 = icmp ule i32 %n, 32
  %wide16 = icmp uge i32 %n, 16
  %pair16 = and i1 %short16, %wide16
  br i1 %pair16, label %words16, label %standard
words16:
  %off16 = sub i32 %n, 16
  %p16 = getelementptr i8, ptr %src, i32 %off16
  %q16 = getelementptr i8, ptr %dst, i32 %off16
  %head16 = load <16 x i8>, ptr %src, align 1
  %tail16 = load <16 x i8>, ptr %p16, align 1
  store <16 x i8> %head16, ptr %dst, align 1
  store <16 x i8> %tail16, ptr %q16, align 1
  ret void
standard:
  call void @llvm.memcpy.p0.p0.i32(ptr %dst, ptr %src, i32 %n, i1 false)
  ret void
repeat:
  %one = icmp eq i32 %d, 1
  br i1 %one, label %fill, label %seed
fill:
  %byte = load i8, ptr %src, align 1
  call void @llvm.memset.p0.i32(ptr %dst, i8 %byte, i32 %n, i1 false)
  ret void
seed:
  %out = phi ptr [%dst, %repeat], [%advanced, %double]
  %left = phi i32 [%n, %repeat], [%remaining, %double]
  %width = phi i32 [%d, %repeat], [%twice, %double]
  %small = icmp ult i32 %width, 16
  %overlap = icmp ugt i32 %left, %width
  %again = and i1 %small, %overlap
  br i1 %again, label %double, label %chunks
double:
  call void @llvm.memcpy.p0.p0.i32(ptr %out, ptr %src, i32 %width, i1 false)
  %advanced = getelementptr i8, ptr %out, i32 %width
  %remaining = sub i32 %left, %width
  %twice = shl i32 %width, 1
  br label %seed
chunks:
  %i = phi i32 [0, %seed], [%next, %word]
  %rest = sub i32 %left, %i
  %a = getelementptr i8, ptr %src, i32 %i
  %b = getelementptr i8, ptr %out, i32 %i
  %full = icmp uge i32 %rest, 16
  br i1 %full, label %word, label %finish
word:
  %v = load <16 x i8>, ptr %a, align 1
  store <16 x i8> %v, ptr %b, align 1
  %next = add i32 %i, 16
  br label %chunks
finish:
  call void @llvm.memcpy.p0.p0.i32(ptr %b, ptr %a, i32 %rest, i1 false)
  ret void
}
