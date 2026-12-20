# mod.rs

Source: `backend/hifishifter-plugin/src/ara/mod.rs`

ARA host adaptation layer. The mapping layer (ARA document model to `TimelineState`) lives in
`hifishifter_ara::mapping`; it is format-independent and the CLAP side reuses the same copy.
Call sites reference it directly. The `model` module implements the `PluginModel` semantic trait
of `ara2-bridge` and accumulates the host's model callbacks into one
`hifishifter_ara::mapping::AraDocument` for the mapping layer to consume.

## Why two layers

The mapping layer depends only on a plain-data `AraDocument`, so it can be tested sample by
sample without a host and without an ARA runtime (`tests/ara_mapping.rs`). The model layer is
its only point of contact with the real ARA.
