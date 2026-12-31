; Fold four independent 16-byte lanes. Every vector read is dominated
; by a 64-byte extent check. Only the final reduction uses stack storage.
declare <2 x i64> @llvm.x86.pclmulqdq(<2 x i64>, <2 x i64>, i8 immarg)
define internal <2 x i64> @rt.crc.fold(<2 x i64> %x, <2 x i64> %y, <2 x i64> %k) alwaysinline "target-features"="+pclmul" {
entry:
  %lo = call <2 x i64> @llvm.x86.pclmulqdq(<2 x i64> %x, <2 x i64> %k, i8 0)
  %hi = call <2 x i64> @llvm.x86.pclmulqdq(<2 x i64> %x, <2 x i64> %k, i8 17)
  %t = xor <2 x i64> %lo, %hi
  %r = xor <2 x i64> %t, %y
  ret <2 x i64> %r
}
define internal i32 @rt.crc32(i32 %seed, ptr %data, i64 %n) "target-features"="+pclmul" {
entry:
  %scratch = alloca <2 x i64>, align 16
  %init = xor i32 %seed, -1
  %short = icmp ult i64 %n, 64
  br i1 %short, label %tail, label %start
start:
  %wide = zext i32 %init to i64
  %v = insertelement <2 x i64> zeroinitializer, i64 %wide, i32 0
  %p1 = getelementptr i8, ptr %data, i64 16
  %p2 = getelementptr i8, ptr %data, i64 32
  %p3 = getelementptr i8, ptr %data, i64 48
  %first = load <2 x i64>, ptr %data, align 1
  %a0 = xor <2 x i64> %first, %v
  %b0 = load <2 x i64>, ptr %p1, align 1
  %c0 = load <2 x i64>, ptr %p2, align 1
  %d0 = load <2 x i64>, ptr %p3, align 1
  br label %loop
loop:
  %i = phi i64 [64, %start], [%next, %body]
  %a = phi <2 x i64> [%a0, %start], [%a1, %body]
  %b = phi <2 x i64> [%b0, %start], [%b1, %body]
  %c = phi <2 x i64> [%c0, %start], [%c1, %body]
  %d = phi <2 x i64> [%d0, %start], [%d1, %body]
  %left = sub i64 %n, %i
  %full = icmp uge i64 %left, 64
  br i1 %full, label %body, label %combine
body:
  %aa = getelementptr i8, ptr %data, i64 %i
  %bb = getelementptr i8, ptr %p1, i64 %i
  %cc = getelementptr i8, ptr %p2, i64 %i
  %dd = getelementptr i8, ptr %p3, i64 %i
  %ax = load <2 x i64>, ptr %aa, align 1
  %bx = load <2 x i64>, ptr %bb, align 1
  %cx = load <2 x i64>, ptr %cc, align 1
  %dx = load <2 x i64>, ptr %dd, align 1
  %a1 = call <2 x i64> @rt.crc.fold(<2 x i64> %a, <2 x i64> %ax, <2 x i64> $K512)
  %b1 = call <2 x i64> @rt.crc.fold(<2 x i64> %b, <2 x i64> %bx, <2 x i64> $K512)
  %c1 = call <2 x i64> @rt.crc.fold(<2 x i64> %c, <2 x i64> %cx, <2 x i64> $K512)
  %d1 = call <2 x i64> @rt.crc.fold(<2 x i64> %d, <2 x i64> %dx, <2 x i64> $K512)
  %next = add i64 %i, 64
  br label %loop
combine:
  %ab = call <2 x i64> @rt.crc.fold(<2 x i64> %a, <2 x i64> %b, <2 x i64> $K128)
  %abc = call <2 x i64> @rt.crc.fold(<2 x i64> %ab, <2 x i64> %c, <2 x i64> $K128)
  %abcd = call <2 x i64> @rt.crc.fold(<2 x i64> %abc, <2 x i64> %d, <2 x i64> $K128)
  store <2 x i64> %abcd, ptr %scratch, align 16
  %reduced = call i32 @rt.crc.tail(i32 0, ptr %scratch, i64 16)
  %rest = getelementptr i8, ptr %data, i64 %i
  br label %tail
tail:
  %s = phi i32 [%init, %entry], [%reduced, %combine]
  %at = phi ptr [%data, %entry], [%rest, %combine]
  %count = phi i64 [%n, %entry], [%left, %combine]
  %raw = call i32 @rt.crc.tail(i32 %s, ptr %at, i64 %count)
  %out = xor i32 %raw, -1
  ret i32 %out
}
