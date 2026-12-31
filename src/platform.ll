
declare ptr @sdp_call(i64, i64, ptr, i64, ptr, i64, ptr, i64, i64, i64, ptr)
define internal %slice @rt.os_platform(i64 %v0, i64 %v1, %slice %s2, %slice %s3, %slice %s4, i64 %v6, i64 %v7) {
  %p2 = extractvalue %slice %s2, 0
  %n2 = extractvalue %slice %s2, 1
  %p3 = extractvalue %slice %s3, 0
  %n3 = extractvalue %slice %s3, 1
  %p4 = extractvalue %slice %s4, 0
  %n4 = extractvalue %slice %s4, 1
  %size = alloca i64
  %data = call ptr @sdp_call(i64 %v0, i64 %v1, ptr %p2, i64 %n2, ptr %p3, i64 %n3, ptr %p4, i64 %n4, i64 %v6, i64 %v7, ptr %size)
  %failed = icmp eq ptr %data, null
  br i1 %failed, label %error, label %ok
error:
  ret %slice {ptr @rt.empty, i64 0, ptr null}
ok:
  %n = load i64, ptr %size
  call void @rt.track(ptr %data, i64 0)
  %result = call %slice @rt.owned(ptr %data, i64 %n, i64 %n, i1 false)
  ret %slice %result
}
declare ptr @sd31_cell(ptr,ptr)
declare ptr @sd31_take(ptr)
declare ptr @sd31_spawn(ptr,ptr,ptr)
declare void @sd31_drop(ptr)
declare void @sd31_ref(ptr)
declare void @sd31_unlock(ptr,ptr)
declare ptr @sd31_map(ptr,i64,ptr)

define internal %slice @rt.os_mmap(%slice %path) {
  %p = extractvalue %slice %path, 0
  %n = extractvalue %slice %path, 1
  %size = alloca i64
  %data = call ptr @sd31_map(ptr %p, i64 %n, ptr %size)
  %len = load i64, ptr %size
  %zero = icmp eq i64 %len, 0
  br i1 %zero, label %empty, label %check
empty:
  ret %slice {ptr @rt.empty, i64 0, ptr null}
check:
  %failed = icmp eq ptr %data, null
  br i1 %failed, label %error, label %ok
error:
  ret %slice zeroinitializer
ok:
  call void @rt.track(ptr %data, i64 %len)
  %value = call %slice @rt.owned(ptr %data, i64 %len, i64 %len, i1 true)
  ret %slice %value
}
