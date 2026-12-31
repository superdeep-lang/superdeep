define internal ptr @sd.launch(ptr %env, ptr %table) {
  %slot = getelementptr ptr, ptr %table, i64 1
  %run = load ptr, ptr %slot
  %cell = call ptr %run(ptr %env)
  %drop = load ptr, ptr %table
  call void @sd.drain(ptr %env, i64 1, i64 1, ptr %drop)
  call void @rt.flush()
  ret ptr %cell
}
