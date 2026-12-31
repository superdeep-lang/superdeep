%sd.job = type { ptr, i64, i64, ptr }
define internal void @sd.enqueue(ptr %work, ptr %data, i64 %len, i64 %raw, ptr %drop) {
  %nil = icmp eq ptr %data, null
  %empty = icmp eq ptr %data, @rt.empty
  %skip = or i1 %nil, %empty
  br i1 %skip, label %done, label %push
push:
  %slot = call ptr @rt.vec.slot(ptr %work, i64 32)
  %a = insertvalue %sd.job poison, ptr %data, 0
  %b = insertvalue %sd.job %a, i64 %len, 1
  %c = insertvalue %sd.job %b, i64 %raw, 2
  %job = insertvalue %sd.job %c, ptr %drop, 3
  store %sd.job %job, ptr %slot
  br label %done
done:
  ret void
}
define internal void @sd.drain(ptr %data, i64 %len, i64 %raw, ptr %drop) {
  %nil = icmp eq ptr %data, null
  %empty = icmp eq ptr %data, @rt.empty
  %skip = or i1 %nil, %empty
  br i1 %skip, label %done, label %start
start:
  %work = alloca %vec
  store %vec {ptr @rt.empty, i64 0, i64 0}, ptr %work
  %length = getelementptr %vec, ptr %work, i32 0, i32 1
  call void %drop(ptr %work, ptr %data, i64 %len, i64 %raw)
  br label %test
test:
  %n = load i64, ptr %length
  %ptr = load ptr, ptr %work
  %more = icmp ne i64 %n, 0
  br i1 %more, label %pop, label %end
pop:
  %i = sub i64 %n, 1
  store i64 %i, ptr %length
  %slot = getelementptr %sd.job, ptr %ptr, i64 %i
  %job = load %sd.job, ptr %slot
  %buf = extractvalue %sd.job %job, 0
  %count = extractvalue %sd.job %job, 1
  %cap = extractvalue %sd.job %job, 2
  %visit = extractvalue %sd.job %job, 3
  call void %visit(ptr %work, ptr %buf, i64 %count, i64 %cap)
  br label %test
end:
  %allocated = icmp ne ptr %ptr, @rt.empty
  br i1 %allocated, label %free, label %done
free:
  %cp = getelementptr %vec, ptr %work, i32 0, i32 2
  %capacity = load i64, ptr %cp
  call void @rt.vec.dispose(ptr %ptr, i64 %capacity, i64 32)
  br label %done
done:
  ret void
}
