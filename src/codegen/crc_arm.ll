; AArch64 CRC32X processes a little-endian word. No padding is read.
declare i32 @llvm.aarch64.crc32x(i32, i64)
declare i32 @llvm.aarch64.crc32b(i32, i32)
define internal i32 @rt.crc32(i32 %seed, ptr %data, i64 %n) "target-features"="+crc" {
entry:
  %init = xor i32 %seed, -1
  br label %words
words:
  %i = phi i64 [0, %entry], [%next, %word]
  %s = phi i32 [%init, %entry], [%updated, %word]
  %left = sub i64 %n, %i
  %full = icmp uge i64 %left, 8
  br i1 %full, label %word, label %bytes
word:
  %p = getelementptr i8, ptr %data, i64 %i
  %x = load i64, ptr %p, align 1
  %updated = call i32 @llvm.aarch64.crc32x(i32 %s, i64 %x)
  %next = add i64 %i, 8
  br label %words
bytes:
  %j = phi i64 [%i, %words], [%inc, %byte]
  %crc = phi i32 [%s, %words], [%partial, %byte]
  %done = icmp eq i64 %j, %n
  br i1 %done, label %exit, label %byte
byte:
  %q = getelementptr i8, ptr %data, i64 %j
  %b = load i8, ptr %q, align 1
  %wide = zext i8 %b to i32
  %partial = call i32 @llvm.aarch64.crc32b(i32 %crc, i32 %wide)
  %inc = add i64 %j, 1
  br label %bytes
exit:
  %out = xor i32 %crc, -1
  ret i32 %out
}
