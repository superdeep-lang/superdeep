# Proof versus testing

[At 0:36 in the launch film](https://www.youtube.com/watch?v=FMCvf5yif0A&t=36s),
the compiler proves that `quota` always returns a value between 0 and 100.
Then `quota(30)` returns zero and the behavioural test fails.

The [starter project](../src/tools/starter.in) has a simple rule. Keep requests
from 0 to 100 unchanged. Return 0 for smaller requests and 100 for larger ones.
The range contract captures only part of that rule.

## Prove the range

Put [`deep` on your PATH](../README.md#1-install-the-compiler). In an empty
directory, save this draft as `quota.sd`.

```sd
pub verified fn quota(requested: int) -> int ensures(result >= 0 and result <= 100) {
    return 0
}

fn test_quota() {
    assert(quota(30) == 30)
}

fn main() {
    println("quota(30) =", quota(30))
}
```

Run the commands individually. The last command should exit 1.

```console
$ deep verify quota.sd
verified 3 functions
$ deep run quota.sd --release
quota(30) = 0
$ deep test quota.sd --release
running test_quota
test_quota: assertion failed
0 passed, 1 failed
```

Read the `ensures` clause with zero in place of `result`. Both `0 >= 0` and
`0 <= 100` hold for every request. The clause never mentions `requested`,
so the function can ignore its input and still satisfy the contract.

The verifier counts all three functions in the file. Only `quota` declares
a contract. `deep test` runs the assertion that a request for 30 must
return 30. The draft returns 0 instead.

## Keep valid requests unchanged

Replace just `quota` in the same file. Keep the contract, test and `main`
unchanged.

```sd
pub verified fn quota(requested: int) -> int ensures(result >= 0 and result <= 100) {
    if requested < 0 { return 0 }
    if requested > 100 { return 100 }
    return requested
}
```

Run the same commands again. All three now exit 0.

```console
$ deep verify quota.sd
verified 3 functions
$ deep run quota.sd --release
quota(30) = 30
$ deep test quota.sd --release
running test_quota
1 passed, 0 failed
```

The first two branches handle requests outside the range. By the final
return, `requested` is already in range, so returning it preserves the
value. The test checks one such request. The range proof covers every input.

## What would make the proof catch the bug?

Try **Always return zero** in the [interactive repair lab](https://superdeep-lang.org/#repair-lab).
The lab adds `n < 0 or n > 100 or result == n` to the contract for `cap(n)`.
For `n = 1`, both range comparisons are false, so the result must equal 1.
That gives the verifier a counterexample to `return 0`. Choose **Clamp both
ends** to see the repair satisfy the stronger contract.
