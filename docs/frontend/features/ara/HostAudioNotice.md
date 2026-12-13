# HostAudioNotice.tsx

Source: `frontend/src/features/ara/HostAudioNotice.tsx`

Host audio notice bar (plugin mode): makes it clear why a clip has no content.

## Why a banner and not one more status-bar chip

These symptoms are highly misleading: the track and the clip are visible and can be dragged to change the host, only the clip has no content. The user cannot tell whether they are using it wrong or the plugin is broken. The status bar's `等待宿主音频` ("waiting for host audio") is also exactly the normal reading while loading, so it cannot distinguish these situations. The banner gives the **cause plus an actionable next step**, and disappears automatically once the problem is gone.

## Why one banner per cause

Their **next steps are completely different**:

- folder parent track => change the track layout;
- regions were assigned but do not match => check that the track's clips and regions correspond one to one;
- some clips were skipped => look at which kind of clip is unsupported.

One shared sentence would send the user toward something unrelated.

## Why there are no "host unsupported / ARA only" banners

That whole family was deleted. ARA-only hosts (Studio One / Cubase / Nuendo / Logic ...) work normally: the timeline has content, audio plays, parameters can be adjusted; the only read-only part is writing clip geometry back, and that is gated by a capability bit, so no banner is needed. A host that provides neither the native extension nor ARA never gets a document at all; the plugin reports the terminal error `ARA_NOT_BOUND`, and it does not show up as "blank timeline + a banner that guesses the wrong direction".

## Wording red line

Do not say "the ARA specification does not support crossing tracks". The ARA 2.0 specification **allows** one instance to serve several region sequences; the real reason is that **REAPER manages ARA plugins per track**. A wrong explanation misleads the user (and any improvement direction that later becomes actually feasible).
