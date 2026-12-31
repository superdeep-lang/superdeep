from transactions import sum_active

row = b'{"active":true,"amount":42,"meta":{"label":"ok","items":[]}}\n'
assert sum_active(row * 1000) == 42000
assert sum_active('{"active":false,"amount":1,"city":"東京"}') == 0
assert sum_active(b'{"active":true,"amount":9223372036854775807}\n' + row) == -1
for bad in [b'', b'false', b'{}', b'{"active":true,"amount":-1}', b'{"active":1,"amount":3}',
            b'{"active":true,"amount":9223372036854775808}', b'{"active":true,"amount":null}',
            b'{"active":true,"amount":4,"note":"\xff"}']:
    assert sum_active(row + bad + b'\n') == -1
data = bytearray(row)
assert sum_active(data) == 42
data.extend(row)
assert sum_active(data) == 84
print("Python JSON OK")
