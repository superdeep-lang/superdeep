; Target-independent primitives shared by the native and wasm runtimes.
declare i64 @llvm.ctpop.i64(i64)
@rt.pairs = private constant [200 x i8] c"00010203040506070809101112131415161718192021222324252627282930313233343536373839404142434445464748495051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899", align 2

@rt.pow10 = private constant [23 x double] [
  double 1.0e+0,
  double 1.0e+1,
  double 1.0e+2,
  double 1.0e+3,
  double 1.0e+4,
  double 1.0e+5,
  double 1.0e+6,
  double 1.0e+7,
  double 1.0e+8,
  double 1.0e+9,
  double 1.0e+10,
  double 1.0e+11,
  double 1.0e+12,
  double 1.0e+13,
  double 1.0e+14,
  double 1.0e+15,
  double 1.0e+16,
  double 1.0e+17,
  double 1.0e+18,
  double 1.0e+19,
  double 1.0e+20,
  double 1.0e+21,
  double 1.0e+22
]
define internal void @rt.require(i1 %valid, %slice %message) alwaysinline {
  br i1 %valid, label %ok, label %bad
bad:
  call void @rt.die(%slice %message)
  unreachable
ok:
  ret void
}

define internal i1 @rt.equal(%slice %a, %slice %b) {
  %m = extractvalue %slice %a, 1
  %n = extractvalue %slice %b, 1
  %same = icmp eq i64 %m, %n
  br i1 %same, label %compare, label %different
different:
  ret i1 false
compare:
  %x = extractvalue %slice %a, 0
  %y = extractvalue %slice %b, 0
  %cmp = call i32 @memcmp(ptr %x, ptr %y, i64 %m)
  %r = icmp eq i32 %cmp, 0
  ret i1 %r
}

; Clinger's short decimal path. A 15-digit integer fits exactly in binary64.
; So do 10^0 through 10^22 (5^22 fits in 53 bits). Round once, using a real
; division for negative powers. The target supplies the extended decimal path.
define internal double @rt.try_float(%slice %text) {
entry:
  %data = extractvalue %slice %text, 0
  %n = extractvalue %slice %text, 1
  %empty = icmp eq i64 %n, 0
  br i1 %empty, label %slow, label %sign
sign:
  %head = load i8, ptr %data
  %neg = icmp eq i8 %head, 45
  %pos = icmp eq i8 %head, 43
  %signed = or i1 %neg, %pos
  %start = zext i1 %signed to i64
  br label %scan
scan:
  %i = phi i64 [ %start, %sign ], [ %next, %append ], [ %next, %dot ]
  %mant = phi i64 [ 0, %sign ], [ %kept, %append ], [ %mant, %dot ]
  %discarded = phi i64 [ 0, %sign ], [ %skipcount, %append ], [ %discarded, %dot ]
  ; Index after the dot, or zero when no dot was seen.
  %point = phi i64 [ 0, %sign ], [ %point, %append ], [ %next, %dot ]
  %done = icmp eq i64 %i, %n
  br i1 %done, label %finish, label %load
load:
  %addr = getelementptr i8, ptr %data, i64 %i
  %c = load i8, ptr %addr
  %d = sub i8 %c, 48
  %digit = icmp ult i8 %d, 10
  %next = add i64 %i, 1
  br i1 %digit, label %append, label %other
append:
  %fits = icmp ult i64 %mant, 100000000000000000
  %ten = mul i64 %mant, 10
  %v = zext i8 %d to i64
  %new = add i64 %ten, %v
  %kept = select i1 %fits, i64 %new, i64 %mant
  %plus = add i64 %discarded, 1
  %skipcount = select i1 %fits, i64 %discarded, i64 %plus
  br label %scan
other:
  %decimal = icmp eq i8 %c, 46
  %first = icmp eq i64 %point, 0
  %period = and i1 %decimal, %first
  br i1 %period, label %dot, label %marker
dot:
  br label %scan
marker:
  %lower = or i8 %c, 32
  %exp = icmp eq i8 %lower, 101
  %room = icmp ult i64 %next, %n
  %ok = and i1 %exp, %room
  br i1 %ok, label %esign, label %slow
esign:
  %ep = getelementptr i8, ptr %data, i64 %next
  %ec = load i8, ptr %ep
  %eneg = icmp eq i8 %ec, 45
  %epos = icmp eq i8 %ec, 43
  %esigned = or i1 %eneg, %epos
  %skip = zext i1 %esigned to i64
  %begin = add i64 %next, %skip
  %present = icmp ult i64 %begin, %n
  br i1 %present, label %exponent, label %slow
exponent:
  %j = phi i64 [ %begin, %esign ], [ %inc, %acc ]
  %power = phi i64 [ 0, %esign ], [ %updated, %acc ]
  %ptr = getelementptr i8, ptr %data, i64 %j
  %ch = load i8, ptr %ptr
  %byte = sub i8 %ch, 48
  %numeric = icmp ult i8 %byte, 10
  %bounded = icmp ult i64 %power, 100000000
  %valid = and i1 %numeric, %bounded
  br i1 %valid, label %acc, label %slow
acc:
  %by10 = mul i64 %power, 10
  %ed = zext i8 %byte to i64
  %updated = add i64 %by10, %ed
  %inc = add i64 %j, 1
  %last = icmp eq i64 %inc, %n
  br i1 %last, label %signedexp, label %exponent
signedexp:
  %minus = sub i64 0, %updated
  %e = select i1 %eneg, i64 %minus, i64 %updated
  br label %finish
finish:
  %explicit = phi i64 [ 0, %scan ], [ %e, %signedexp ]
  %haspoint = icmp ne i64 %point, 0
  %punct = zext i1 %haspoint to i64
  %minimum = add i64 %start, %punct
  %hasdigits = icmp ugt i64 %i, %minimum
  %places = sub i64 %i, %point
  %fraction = select i1 %haspoint, i64 %places, i64 0
  %scale = sub i64 %explicit, %fraction
  %biased = add i64 %scale, 22
  %small = icmp ule i64 %biased, 44
  %exact = icmp ult i64 %mant, 1000000000000000
  %fast = and i1 %exact, %small
  br i1 %hasdigits, label %validnumber, label %slow
validnumber:
  br i1 %fast, label %convert, label %extended
extended:
  %power10 = add i64 %scale, %discarded
  %large = call double @rt.extended(%slice %text, i64 %mant, i64 %power10, i1 %neg)
  ret double %large
convert:
  %x = uitofp i64 %mant to double
  %negative = fneg double %x
  %number = select i1 %neg, double %negative, double %x
  %divide = icmp slt i64 %scale, 0
  %inverse = sub i64 0, %scale
  %abs = select i1 %divide, i64 %inverse, i64 %scale
  %slot = getelementptr [23 x double], ptr @rt.pow10, i64 0, i64 %abs
  %factor = load double, ptr %slot
  br i1 %divide, label %div, label %mul
div:
  %q = fdiv double %number, %factor
  ret double %q
mul:
  %p = fmul double %number, %factor
  ret double %p
slow:
  %fallback = tail call double @rt.float.slow(%slice %text)
  ret double %fallback
}

; Format backwards, two digits per division. The magnitude is unsigned,
; including for the most negative signed value.
define internal %slice @rt.digits(ptr %buf, i64 %value, i1 %negative) {
entry:
  br label %pair
pair:
  %v = phi i64 [%value, %entry], [%quot, %pair]
  %end = phi i64 [20, %entry], [%at, %pair]
  %quot = udiv i64 %v, 100
  %rem = urem i64 %v, 100
  %off = shl i64 %rem, 1
  %src = getelementptr i8, ptr @rt.pairs, i64 %off
  %two = load i16, ptr %src, align 2
  %at = sub i64 %end, 2
  %dst = getelementptr i8, ptr %buf, i64 %at
  store i16 %two, ptr %dst, align 2
  %more = icmp ne i64 %quot, 0
  br i1 %more, label %pair, label %trim
trim:
  %single = icmp ult i64 %v, 10
  %skip = zext i1 %single to i64
  %digits = add i64 %at, %skip
  br i1 %negative, label %minus, label %emit
minus:
  %sign = sub i64 %digits, 1
  %where = getelementptr i8, ptr %buf, i64 %sign
  store i8 45, ptr %where
  br label %emit
emit:
  %start = phi i64 [%digits, %trim], [%sign, %minus]
  %n = sub i64 20, %start
  %p = getelementptr i8, ptr %buf, i64 %start
  %a = insertvalue %slice zeroinitializer, ptr %p, 0
  %s = insertvalue %slice %a, i64 %n, 1
  ret %slice %s
}

define internal %slice @rt.str.int(i64 %value, i1 %signed) {
  %buf = alloca [20 x i8], align 8
  %sign = icmp slt i64 %value, 0
  %negative = and i1 %sign, %signed
  %neg = sub i64 0, %value
  %magnitude = select i1 %negative, i64 %neg, i64 %value
  %s = call %slice @rt.digits(ptr %buf, i64 %magnitude, i1 %negative)
  %text = call %slice @rt.concat(%slice {ptr @rt.empty, i64 0, ptr null}, %slice %s)
  ret %slice %text
}

define internal void @rt.vec.reserve(ptr %desc, i64 %stride, i64 %want) {
  %cap_ptr = getelementptr %vec, ptr %desc, i32 0, i32 2
  %raw = load i64, ptr %cap_ptr
  %cap = and i64 %raw, 9223372036854775807
  %larger = icmp ugt i64 %want, %cap
  br i1 %larger, label %grow, label %end
grow:
  call void @rt.vec.grow(ptr %desc, i64 %stride, i64 %want)
  br label %end
end:
  ret void
}

define internal void @rt.vec.grow(ptr %desc, i64 %stride, i64 %want) noinline cold {
  %cap_ptr = getelementptr %vec, ptr %desc, i32 0, i32 2
  %raw = load i64, ptr %cap_ptr
  %cap = and i64 %raw, 9223372036854775807
  %empty = icmp eq i64 %cap, 0
  %twice = shl i64 %cap, 1
  %growth = select i1 %empty, i64 4, i64 %twice
  %automatic = icmp eq i64 %want, 0
  %next = select i1 %automatic, i64 %growth, i64 %want
  %max = udiv i64 9223372036854775807, %stride
  %fits = icmp ule i64 %next, %max
  call void @rt.require(i1 %fits, %slice $SIZE)
  %data = load ptr, ptr %desc
  %bytes = mul i64 %stride, %next
  %p = call ptr @rt.aligned(i64 %bytes)
  br i1 %empty, label %install, label %move
move:
  %lp = getelementptr %vec, ptr %desc, i32 0, i32 1
  %len = load i64, ptr %lp
  %used = mul i64 %stride, %len
  call void @llvm.memcpy.p0.p0.i64(ptr %p, ptr %data, i64 %used, i1 false)
  call void @rt.vec.dispose(ptr %data, i64 %raw, i64 %stride)
  br label %install
install:
  store ptr %p, ptr %desc
  store i64 %next, ptr %cap_ptr
  ret void
}

define internal ptr @rt.vec.slot(ptr %desc, i64 %stride) alwaysinline {
  %len_ptr = getelementptr %vec, ptr %desc, i32 0, i32 1
  %cap_ptr = getelementptr %vec, ptr %desc, i32 0, i32 2
  %len = load i64, ptr %len_ptr
  %raw = load i64, ptr %cap_ptr
  %cap = and i64 %raw, 9223372036854775807
  %full = icmp eq i64 %len, %cap
  br i1 %full, label %grow, label %insert
grow:
  call void @rt.vec.grow(ptr %desc, i64 %stride, i64 0)
  br label %insert
insert:
  %data = load ptr, ptr %desc
  %off = mul i64 %stride, %len
  %p = getelementptr i8, ptr %data, i64 %off
  %next = add i64 %len, 1
  store i64 %next, ptr %len_ptr
  ret ptr %p
}

define internal i64 @rt.mix(i64 %x) {
  %a = lshr i64 %x, 32
  %b = xor i64 %x, %a
  %c = mul i64 %b, -7046029254386353131
  %d = lshr i64 %c, 32
  %e = xor i64 %d, %c
  ret i64 %e
}

; Deterministic, non-cryptographic hash of the entire byte key.
define internal i64 @rt.hash(%slice %key) {
entry:
  %data = extractvalue %slice %key, 0
  %n = extractvalue %slice %key, 1
  %limit = and i64 %n, -8
  %seed = xor i64 %n, 1469598103934665603
  br label %blocks
blocks:
  %offset = phi i64 [0, %entry], [%advance, %word]
  %acc = phi i64 [%seed, %entry], [%merged, %word]
  %done = icmp eq i64 %offset, %limit
  br i1 %done, label %test, label %word
word:
  %addr = getelementptr i8, ptr %data, i64 %offset
  %chunk = load i64, ptr %addr, align 1
  %joined = xor i64 %chunk, %acc
  %merged = call i64 @rt.mix(i64 %joined)
  %advance = add i64 %offset, 8
  br label %blocks
test:
  %i = phi i64 [%limit, %blocks], [%next, %body]
  %h = phi i64 [%acc, %blocks], [%new, %body]
  %end = icmp eq i64 %i, %n
  br i1 %end, label %finish, label %body
body:
  %p = getelementptr i8, ptr %data, i64 %i
  %v = load i8, ptr %p
  %b = zext i8 %v to i64
  %t = xor i64 %h, %b
  %new = mul i64 %t, 1099511628211
  %next = add i64 %i, 1
  br label %test
finish:
  %result = call i64 @rt.mix(i64 %h)
  ret i64 %result
}

define internal i64 @rt.compare(%slice %a, %slice %b) {
  %p = extractvalue %slice %a, 0
  %q = extractvalue %slice %b, 0
  %n = extractvalue %slice %a, 1
  %m = extractvalue %slice %b, 1
  %less = icmp ult i64 %n, %m
  %len = select i1 %less, i64 %n, i64 %m
  %cmp = call i32 @memcmp(ptr %p, ptr %q, i64 %len)
  %r = sext i32 %cmp to i64
  %same = icmp eq i32 %cmp, 0
  %diff = sub i64 %n, %m
  %res = select i1 %same, i64 %diff, i64 %r
  ret i64 %res
}

define internal i64 @rt.find_byte(%slice %s, i64 %b, i64 %start) {
  %p = extractvalue %slice %s, 0
  %n = extractvalue %slice %s, 1
  %valid = icmp ule i64 %start, %n
  %byte = icmp ult i64 %b, 256
  %ok = and i1 %valid, %byte
  br i1 %ok, label %search, label %miss
search:
  %ch = trunc i64 %b to i32
  %data = getelementptr i8, ptr %p, i64 %start
  %len = sub i64 %n, %start
  %res = call ptr @memchr(ptr %data, i32 %ch, i64 %len)
  %none = icmp eq ptr %res, null
  br i1 %none, label %miss, label %hit
hit:
  %x = ptrtoint ptr %res to i64
  %y = ptrtoint ptr %p to i64
  %i = sub i64 %x, %y
  ret i64 %i
miss:
  ret i64 -1
}

; Test both ends of 16 candidate substrings, then verify in ascending order.
; Only enter the vector loop when the final lane's final byte fits.
define internal <16 x i1> @rt.candidates(ptr %p, i64 %i, i64 %last, <16 x i8> %a, <16 x i8> %b) alwaysinline {
  %ptr = getelementptr i8, ptr %p, i64 %i
  %back = getelementptr i8, ptr %ptr, i64 %last
  %x = load <16 x i8>, ptr %ptr, align 1
  %y = load <16 x i8>, ptr %back, align 1
  %f = icmp eq <16 x i8> %x, %a
  %l = icmp eq <16 x i8> %y, %b
  %both = and <16 x i1> %f, %l
  ret <16 x i1> %both
}

; Isolate the wide skip loop from memcmp calls and their register clobbers.
define internal i64 @rt.find_from(%slice %text, %slice %needle, i64 %start) noinline {
entry:
  %p = extractvalue %slice %text, 0
  %n = extractvalue %slice %text, 1
  %q = extractvalue %slice %needle, 0
  %m = extractvalue %slice %needle, 1
  %valid = icmp ule i64 %start, %n
  %remaining = sub i64 %n, %start
  %fits = icmp ule i64 %m, %remaining
  %ok = and i1 %valid, %fits
  br i1 %ok, label %check, label %miss
check:
  %empty = icmp eq i64 %m, 0
  br i1 %empty, label %here, label %init
here:
  ret i64 %start
init:
  %last = sub i64 %m, 1
  %limit = sub i64 %n, %last
  %end = getelementptr i8, ptr %q, i64 %last
  %a = load i8, ptr %q
  %b = load i8, ptr %end
  %av = insertelement <16 x i8> poison, i8 %a, i32 0
  %bv = insertelement <16 x i8> poison, i8 %b, i32 0
  %first = shufflevector <16 x i8> %av, <16 x i8> poison, <16 x i32> zeroinitializer
  %final = shufflevector <16 x i8> %bv, <16 x i8> poison, <16 x i32> zeroinitializer
  br label %scan
scan:
  %baseidx = phi i64 [%start, %init], [%next, %advance]
  %i = call i64 @rt.skip(ptr %p, i64 %baseidx, i64 %last, i64 %limit, <16 x i8> %first, <16 x i8> %final)
  %left = sub i64 %limit, %i
  br label %small
small:
  %wide = icmp uge i64 %left, 16
  br i1 %wide, label %block, label %tail
block:
  %both = call <16 x i1> @rt.candidates(ptr %p, i64 %i, i64 %last, <16 x i8> %first, <16 x i8> %final)
  %mask = bitcast <16 x i1> %both to i16
  br label %candidates
candidates:
  %bits = phi i16 [%mask, %block], [%rest, %verify]
  %any = icmp ne i16 %bits, 0
  br i1 %any, label %verify, label %advance
verify:
  %bit = call i16 @llvm.cttz.i16(i16 %bits, i1 true)
  %lane = zext i16 %bit to i64
  %idx = add i64 %i, %lane
  %addr = getelementptr i8, ptr %p, i64 %idx
  %cmp = call i32 @memcmp(ptr %addr, ptr %q, i64 %m)
  %match = icmp eq i32 %cmp, 0
  %dec = sub i16 %bits, 1
  %rest = and i16 %bits, %dec
  br i1 %match, label %hit, label %candidates
hit:
  ret i64 %idx
advance:
  %next = add i64 %i, 16
  br label %scan
tail:
  %j = phi i64 [%i, %small], [%inc, %one]
  %more = icmp ult i64 %j, %limit
  br i1 %more, label %one, label %miss
one:
  %pos = getelementptr i8, ptr %p, i64 %j
  %c = call i32 @memcmp(ptr %pos, ptr %q, i64 %m)
  %eq = icmp eq i32 %c, 0
  %inc = add i64 %j, 1
  br i1 %eq, label %found, label %tail
found:
  ret i64 %j
miss:
  ret i64 -1
}

define internal i64 @rt.skip(ptr %p, i64 %start, i64 %last, i64 %limit, <16 x i8> %first, <16 x i8> %final) noinline {
entry:
  br label %test
test:
  %i = phi i64 [%start, %entry], [%skip,%batch]
  %left = sub i64 %limit, %i
  %large = icmp uge i64 %left, 64
  br i1 %large, label %batch, label %block
batch:
  %i1 = add i64 %i, 16
  %i2 = add i64 %i, 32
  %i3 = add i64 %i, 48
  %skip = add i64 %i, 64
  %v0 = call <16 x i1> @rt.candidates(ptr %p, i64 %i, i64 %last, <16 x i8> %first, <16 x i8> %final)
  %v1 = call <16 x i1> @rt.candidates(ptr %p, i64 %i1, i64 %last, <16 x i8> %first, <16 x i8> %final)
  %v2 = call <16 x i1> @rt.candidates(ptr %p, i64 %i2, i64 %last, <16 x i8> %first, <16 x i8> %final)
  %v3 = call <16 x i1> @rt.candidates(ptr %p, i64 %i3, i64 %last, <16 x i8> %first, <16 x i8> %final)
  %v01 = or <16 x i1> %v0, %v1
  %v23 = or <16 x i1> %v2, %v3
  %all = or <16 x i1> %v01, %v23
  %maybe = call i1 @llvm.vector.reduce.or.v16i1(<16 x i1> %all)
  br i1 %maybe, label %block, label %test
block:
  ret i64 %i
}

; Search for a byte in either inclusive interval. Subtract the lower bound
; modulo 256 and compare with the width, then locate the first matching lane.
define internal i64 @rt.find_ranges(%slice %s, i64 %start, i64 %a, i64 %b, i64 %c, i64 %d) {
  %ptr = extractvalue %slice %s, 0
  %n = extractvalue %slice %s, 1
  %valid = icmp ult i64 %start, %n
  %ab = icmp ule i64 %a, %b
  %cd = icmp ule i64 %c, %d
  %bv = icmp ult i64 %b, 256
  %dv = icmp ult i64 %d, 256
  %x = and i1 %ab, %cd
  %y = and i1 %bv, %dv
  %z = and i1 %x, %y
  %ok = and i1 %valid, %z
  br i1 %ok, label %setup, label %miss
setup:
  %lo = trunc i64 %a to i8
  %hi = trunc i64 %c to i8
  %last0 = trunc i64 %b to i8
  %last1 = trunc i64 %d to i8
  %r = sub i8 %last0, %lo
  %t = sub i8 %last1, %hi
  %aa = insertelement <32 x i8> poison, i8 %lo, i32 0
  %cc = insertelement <32 x i8> poison, i8 %hi, i32 0
  %rr = insertelement <32 x i8> poison, i8 %r, i32 0
  %tt = insertelement <32 x i8> poison, i8 %t, i32 0
  %va = shufflevector <32 x i8> %aa, <32 x i8> poison, <32 x i32> zeroinitializer
  %vc = shufflevector <32 x i8> %cc, <32 x i8> poison, <32 x i32> zeroinitializer
  %vr = shufflevector <32 x i8> %rr, <32 x i8> poison, <32 x i32> zeroinitializer
  %vt = shufflevector <32 x i8> %tt, <32 x i8> poison, <32 x i32> zeroinitializer
  br label %loop
loop:
  %i = phi i64 [%start, %setup], [%next, %advance]
  %remaining = sub i64 %n, %i
  %full = icmp uge i64 %remaining, 32
  br i1 %full, label %wide, label %tail
wide:
  %p = getelementptr i8, ptr %ptr, i64 %i
  %chunk = load <32 x i8>, ptr %p, align 1
  %da = sub <32 x i8> %chunk, %va
  %dc = sub <32 x i8> %chunk, %vc
  %first = icmp ule <32 x i8> %da, %vr
  %second = icmp ule <32 x i8> %dc, %vt
  %both = or <32 x i1> %first, %second
  %bits = bitcast <32 x i1> %both to i32
  %any = icmp ne i32 %bits, 0
  br i1 %any, label %found, label %advance
found:
  %k = call i32 @llvm.cttz.i32(i32 %bits, i1 true)
  %offset = zext i32 %k to i64
  %at = add i64 %i, %offset
  ret i64 %at
advance:
  %next = add i64 %i, 32
  br label %loop
tail:
  %j = phi i64 [%i, %loop], [%inc, %one]
  %more = icmp ult i64 %j, %n
  br i1 %more, label %one, label %miss
one:
  %q = getelementptr i8, ptr %ptr, i64 %j
  %ch = load i8, ptr %q
  %u = sub i8 %ch, %lo
  %v = sub i8 %ch, %hi
  %left = icmp ule i8 %u, %r
  %right = icmp ule i8 %v, %t
  %hit = or i1 %left, %right
  %inc = add i64 %j, 1
  br i1 %hit, label %yes, label %tail
yes:
  ret i64 %j
miss:
  ret i64 -1
}

; Reserve once per geometric growth. The String source cannot alias the
; exclusive byte vector. In particular, snapshots below own their bytes.
define internal void @rt.extend(ptr %desc, %slice %s) alwaysinline {
  %slot = getelementptr %vec, ptr %desc, i32 0, i32 1
  %len = load i64, ptr %slot
  %p = extractvalue %slice %s, 0
  %n = extractvalue %slice %s, 1
  %want = add i64 %len, %n
  %fits = icmp sge i64 %want, 0
  call void @rt.require(i1 %fits, %slice $SIZE)
  %cp = getelementptr %vec, ptr %desc, i32 0, i32 2
  %raw = load i64, ptr %cp
  %cap = and i64 %raw, 9223372036854775807
  %grow = icmp ugt i64 %want, %cap
  br i1 %grow, label %reserve, label %copy
reserve:
  %twice = shl i64 %cap, 1
  %larger = icmp sgt i64 %twice, %want
  %next = select i1 %larger, i64 %twice, i64 %want
  call void @rt.vec.grow(ptr %desc, i64 1, i64 %next)
  br label %copy
copy:
  %data = load ptr, ptr %desc
  %at = getelementptr i8, ptr %data, i64 %len
  call void @llvm.memcpy.p0.p0.i64(ptr %at, ptr %p, i64 %n, i1 false)
  store i64 %want, ptr %slot
  ret void
}

define internal %slice @rt.byte_string(%vec %v) {
  %p = extractvalue %vec %v, 0
  %n = extractvalue %vec %v, 1
  %a = insertvalue %slice zeroinitializer, ptr %p, 0
  %s = insertvalue %slice %a, i64 %n, 1
  %copy = call %slice @rt.concat(%slice {ptr @rt.empty, i64 0, ptr null}, %slice %s)
  ret %slice %copy
}

; Unaligned little-endian word for the supported little-endian backends.
define internal i64 @rt.load_le64(%slice %data, i64 %at) alwaysinline {
  %size = extractvalue %slice %data, 1
  %limit = sub i64 %size, 8
  %start = icmp sge i64 %at, 0
  %end = icmp sle i64 %at, %limit
  %ok = and i1 %start, %end
  call void @rt.require(i1 %ok, %slice $SIZE)
  %base = extractvalue %slice %data, 0
  %p = getelementptr i8, ptr %base, i64 %at
  %word = load i64, ptr %p, align 1
  ret i64 %word
}

; First occurrence of either two-byte prefix, including pairs crossing
; vector boundaries. A full iteration needs 33 accessible bytes.
declare i32 @llvm.cttz.i32(i32, i1 immarg)
define internal i64 @rt.find_pairs(%slice %s, i64 %start, i64 %a, i64 %b, i64 %c, i64 %d) {
  %ptr = extractvalue %slice %s, 0
  %n = extractvalue %slice %s, 1
  %valid = icmp ult i64 %start, %n
  %ab = or i64 %a, %b
  %cd = or i64 %c, %d
  %all = or i64 %ab, %cd
  %bytes = icmp ult i64 %all, 256
  %ok = and i1 %valid, %bytes
  br i1 %ok, label %setup, label %miss
setup:
  %limit = sub i64 %n, 1
  %ba = trunc i64 %a to i8
  %sa = insertelement <32 x i8> poison, i8 %ba, i32 0
  %va = shufflevector <32 x i8> %sa, <32 x i8> poison, <32 x i32> zeroinitializer
  %bb = trunc i64 %b to i8
  %sb = insertelement <32 x i8> poison, i8 %bb, i32 0
  %vb = shufflevector <32 x i8> %sb, <32 x i8> poison, <32 x i32> zeroinitializer
  %bc = trunc i64 %c to i8
  %sc = insertelement <32 x i8> poison, i8 %bc, i32 0
  %vc = shufflevector <32 x i8> %sc, <32 x i8> poison, <32 x i32> zeroinitializer
  %bd = trunc i64 %d to i8
  %sd = insertelement <32 x i8> poison, i8 %bd, i32 0
  %vd = shufflevector <32 x i8> %sd, <32 x i8> poison, <32 x i32> zeroinitializer
  br label %loop
loop:
  %i = phi i64 [%start, %setup], [%next, %advance]
  %remaining = sub i64 %limit, %i
  %full = icmp uge i64 %remaining, 32
  br i1 %full, label %wide, label %tail
wide:
  %p = getelementptr i8, ptr %ptr, i64 %i
  %q = getelementptr i8, ptr %p, i64 1
  %x = load <32 x i8>, ptr %p, align 1
  %y = load <32 x i8>, ptr %q, align 1
  %ax = icmp eq <32 x i8> %x, %va
  %by = icmp eq <32 x i8> %y, %vb
  %cx = icmp eq <32 x i8> %x, %vc
  %dy = icmp eq <32 x i8> %y, %vd
  %first = and <32 x i1> %ax, %by
  %second = and <32 x i1> %cx, %dy
  %both = or <32 x i1> %first, %second
  %bits = bitcast <32 x i1> %both to i32
  %any = icmp ne i32 %bits, 0
  br i1 %any, label %found, label %advance
found:
  %k = call i32 @llvm.cttz.i32(i32 %bits, i1 true)
  %offset = zext i32 %k to i64
  %at = add i64 %i, %offset
  ret i64 %at
advance:
  %next = add i64 %i, 32
  br label %loop
tail:
  %j = phi i64 [%i, %loop], [%inc, %one]
  %more = icmp ult i64 %j, %limit
  br i1 %more, label %one, label %miss
one:
  %u = getelementptr i8, ptr %ptr, i64 %j
  %v = getelementptr i8, ptr %u, i64 1
  %r = load i8, ptr %u
  %t = load i8, ptr %v
  %ar = icmp eq i8 %r, %ba
  %bt = icmp eq i8 %t, %bb
  %cr = icmp eq i8 %r, %bc
  %dt = icmp eq i8 %t, %bd
  %f = and i1 %ar, %bt
  %g = and i1 %cr, %dt
  %hit = or i1 %f, %g
  %inc = add i64 %j, 1
  br i1 %hit, label %yes, label %tail
yes:
  ret i64 %j
miss:
  ret i64 -1
}
