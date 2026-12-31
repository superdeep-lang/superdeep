; Attached only to QA dispatchers. The empty record counts a property draw.
; Each worker reserves disjoint space. Read after the structured join.
; Driver-only fields follow the dispatch index. Keep the test's public
; arg_count() at zero. The backing argv lives for the whole process.
@qa.ordinal = internal global i64 1, align 8
@qa.argv = internal global ptr null
define internal %slice @qa.arg(i64 %i) {
  %valid = icmp ult i64 %i, 2
  br i1 %valid, label %read, label %empty
read:
  %argv = load ptr, ptr @qa.argv
  %slot = add i64 %i, 2
  %ptr = getelementptr ptr, ptr %argv, i64 %slot
  %text = load ptr, ptr %ptr
  %len = call i64 @strlen(ptr %text)
  %s = insertvalue %slice zeroinitializer, ptr %text, 0
  %result = insertvalue %slice %s, i64 %len, 1
  ret %slice %result
empty:
  ret %slice zeroinitializer
}

@qa.site = internal thread_local global %slice zeroinitializer
@qa.trials = internal global i64 0, align 8
@qa.used = internal global i64 0, align 8
@qa.events = internal global [65536 x i8] zeroinitializer
@qa.magic = private constant [8 x i8] c"SDEEPQA1"

define internal void @qa.record(%slice %event) {
  %size = extractvalue %slice %event, 1
  %trial = icmp eq i64 %size, 0
  br i1 %trial, label %draw, label %reserve
draw:
  %old = atomicrmw add ptr @qa.trials, i64 1 monotonic
  ret void
reserve:
  %width = add i64 %size, 1
  %offset = atomicrmw add ptr @qa.used, i64 %width monotonic
  %limit = sub i64 65536, %offset
  %within = icmp ult i64 %offset, 65536
  %room = icmp ult i64 %size, %limit
  %ok = and i1 %within, %room
  br i1 %ok, label %copy, label %done
copy:
  %src = extractvalue %slice %event, 0
  %dest = getelementptr i8, ptr @qa.events, i64 %offset
  call void @llvm.memcpy.p0.p0.i64(ptr %dest, ptr %src, i64 %size, i1 false)
  br label %done
done:
  ret void
}

; Append [site][events][site bytes][draws][event bytes][magic] to stderr.
; Unlike user output, only a normal return through the dispatcher completes
; a case. A short write or overflowing ledger cannot certify a pass.
define internal void @qa.finish() {
  %n = load atomic i64, ptr @qa.used monotonic, align 8
  %ok = icmp ule i64 %n, 65536
  %size = select i1 %ok, i64 %n, i64 0
  %events = insertvalue %slice {ptr @qa.events, i64 0, ptr null}, i64 %size, 1
  %site = load %slice, ptr @qa.site
  %len = extractvalue %slice %site, 1
  %slot = alloca i64
  store i64 %len, ptr %slot
  %trailer = insertvalue %slice {ptr null, i64 8, ptr null}, ptr %slot, 0
  %source = call i64 @rt.transfer(i32 2, %slice %site, i1 false)
  %a = call i64 @rt.transfer(i32 2, %slice %events, i1 false)
  %sitebytes = call i64 @rt.transfer(i32 2, %slice %trailer, i1 false)
  %b = call i64 @rt.transfer(i32 2, %slice {ptr @qa.trials, i64 8, ptr null}, i1 false)
  %c = call i64 @rt.transfer(i32 2, %slice {ptr @qa.used, i64 8, ptr null}, i1 false)
  %d = call i64 @rt.transfer(i32 2, %slice {ptr @qa.magic, i64 8, ptr null}, i1 false)
  %full = icmp eq i64 %a, %size
  %draws = icmp eq i64 %b, 8
  %length = icmp eq i64 %c, 8
  %magic = icmp eq i64 %d, 8
  %first = and i1 %full, %draws
  %last = and i1 %length, %magic
  %body = and i1 %first, %last
  %loc = icmp eq i64 %source, %len
  %loclen = icmp eq i64 %sitebytes, 8
  %complete = and i1 %loc, %loclen
  %sent = and i1 %complete, %body
  br i1 %sent, label %done, label %broken
broken:
  call void @exit(i32 3)
  unreachable
done:
  ret void
}
