# StatusChip.tsx

Source: `frontend/src/ui/StatusChip.tsx`

Status chip primitive — the only appearance source of small markers such as the status bar and badges.

## Why it is needed

`ParamDataLoadingChip` was extracted at the time with its reason written in a comment (to avoid putting the subscription on the large component that wraps the whole app tree). But after extraction, `App.tsx` again hand-wrote **5 structurally identical** status chips in place (`px-1 py-0` + `accent-3/accent-11` + `fontSize: "var(--qt-fs-xs)"px`), plus one `green-3/green-11` variant.

An extracted component that is not reused is as good as not extracted. This primitive fixes the form of the "status chip" and provides `tone` for semantics, so the 6 places in `App.tsx` can converge on the same component.

Colours use Radix's semantic scale variables (`--accent-*` / `--gray-*` / `--red-*` / `--green-*` / `--amber-*`), so they automatically follow the user's accent colour and light/dark theme.
