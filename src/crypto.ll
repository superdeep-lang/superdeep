
declare ptr @sdc_crypto(i64, ptr, i64, ptr, i64, i64, ptr)
define internal %slice @rt.os_crypto(i64 %v0, %slice %s1, %slice %s2, i64 %v3) {
  %p1 = extractvalue %slice %s1, 0
  %n1 = extractvalue %slice %s1, 1
  %p2 = extractvalue %slice %s2, 0
  %n2 = extractvalue %slice %s2, 1
  %size = alloca i64
  %data = call ptr @sdc_crypto(i64 %v0, ptr %p1, i64 %n1, ptr %p2, i64 %n2, i64 %v3, ptr %size)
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

declare zeroext i1 @sdc_equal(ptr, i64, ptr, i64)
define internal i1 @rt.os_ct_eq(%slice %a, %slice %b) {
  %x = extractvalue %slice %a, 0
  %n = extractvalue %slice %a, 1
  %y = extractvalue %slice %b, 0
  %m = extractvalue %slice %b, 1
  %ok = call zeroext i1 @sdc_equal(ptr %x, i64 %n, ptr %y, i64 %m)
  ret i1 %ok
}
