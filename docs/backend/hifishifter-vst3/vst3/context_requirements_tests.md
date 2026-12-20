# context_requirements_tests.rs

Source: `backend/hifishifter-vst3/src/vst3/context_requirements_tests.rs`

ABI and semantics regression of `IProcessContextRequirements`.

## Why a separate group

This interface has one spot that is very easy to get wrong and whose symptom is very hard to
attribute. The SDK declares it as:

```cpp
class IProcessContextRequirements : public FUnknown
```

It does not inherit `IAudioProcessor`, so its vtable has only 4 slots (`queryInterface` / `addRef`
/ `release` / `getProcessContextRequirements`), not "the 11 slots of `IAudioProcessor` plus 1".

If implemented the latter way, the host would call `getProcessContextRequirements` on slot 3, which
holds `setBusArrangements`: the host would take a `tresult` for a bit mask, so "which fields are
requested" is wrong at the root, with no error and no log on the plugin side. The symptom would only
be "the host sometimes does not send tempo / time signature", a whole layer away from the real
cause. Hence this group pins the slot layout itself, not only the return value.

## Notes on individual cases

- Querying through the real `queryInterface` instead of reading the static table: the host holds a
  pointer, not our static symbol. Only the full path (QI -> dereference vtbl -> call slot 3) proves
  that the function the host actually calls is the right one.
- The sub-object pointer must differ from the component base: otherwise we returned the object start
  and a host call on slot 3 would hit `IComponent::initialize`.
- The mask is asserted bit by bit and not as one magic number: a magic number assertion only reports
  "expected 1247, got 1246" and the reader still has to count bits; per-bit assertions name the lost
  item, and each item corresponds to a concrete consumption point.
- Bits that are not consumed must not be declared: an extra bit makes the host compute one more thing
  for every audio block, with no log able to prove it (an undetectable cost).
- Two instances must get their own sub-object pointers: a shared static object would pass all other
  assertions but give both instances the same address, a silent cross-talk once the sub-object has to
  carry instance state (for example a per-instance requirement set).
- Without the transport-state bit `kPlaying` is undefined, not "inaccurate": the SDK guarantees a
  meaningful `kPlaying` only when the plugin declares `kNeedTransportState`.
