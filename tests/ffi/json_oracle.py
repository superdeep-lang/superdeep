"""Compare the generated library to a deterministic UTF-8 reference corpus."""
import json
import random
import main


def no_constant(token):
    raise ValueError(token)


def valid(data):
    try:
        value = json.loads(data.decode("utf-8"), parse_constant=no_constant)
        # Python can retain unpaired surrogate escapes. Require Unicode scalars.
        json.dumps(value, ensure_ascii=False).encode("utf-8")
    except ValueError:
        return False
    return True


rng = random.Random(1)


def scalar():
    n = rng.randrange(0x110000 - 2048)
    return chr(n + (2048 if n >= 55296 else 0))


alphabet = ['a', '\x00', '\n', '\t', '"', '\\', '/', '🦀', '€', '\u007f']
for i in range(3000):
    text = ''.join(scalar() if j % 2 else rng.choice(alphabet) for j in range(rng.randrange(32)))
    encoded = json.dumps(text, ensure_ascii=bool(i % 2)).encode()
    assert main.matches(encoded, text.encode()), (i, encoded)
    data = json.dumps([True, -7, None, {"xy": text}, 1.25e-7, "", [], {}],
                      ensure_ascii=bool(i % 2)).encode()
    for j in range(12):
        at = rng.randrange(len(data))
        sample = data if j == 0 else data[:at] + bytes([rng.randrange(256)]) + data[at+rng.randrange(3):]
        assert main.accepts(sample) == valid(sample), (i, j, sample)
print("JSON oracle OK")
