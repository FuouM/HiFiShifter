# ara_discovery.rs

Source: `backend/hifishifter-clap/tests/ara_discovery.rs`

Criteria of the ARA-over-CLAP discovery table: IDs, layout, pairing key and real entry behaviour.

## Why real companion types are used

These IDs and structs are a verbatim mirror of the official ARA headers; asserting our own constants
against our own constants is idle. The values are read back from `ara2-bridge-companion` and compared
byte for byte with the copy exposed by `hifishifter_clap::ara`.

## What is asserted now

The entry-level factory table is connected to the shared ARA runtime (the same `ARAFactory` as VST3,
only the association name is the CLAP descriptor ID), so "a factory ID must give a table, any other ID
must give null" is product behaviour; an instance-level extension on an instance without a binder must
still return null.

## REAPER's private draft ID is a **reverse** criterion

It is not any constant of ARACLAP.h, and its host implementation crashes in its own code when real
rendering is needed (see the module docs of `hifishifter_clap::ara`). Its role here is therefore "an
ID that must be refused", not "another acceptable alias"; deleting it from the answer branch needs an
executable case guarding it.

## Entry-level pairing key test

Why this is product behaviour and not a precondition: the entry now connects the **shared** ARA
runtime's `ARAFactory`; in the table the host gets, `get_plugin_id` must be byte-identical with the
descriptor, otherwise the host cannot pair factory and instance, which shows up as "the plugin loads
but never enters ARA".
