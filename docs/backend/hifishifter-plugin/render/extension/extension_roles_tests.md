# extension_roles_tests.rs

Source: `backend/hifishifter-plugin/src/render/extension/extension_roles_tests.rs`

Contract regression tests for ARA role assignment.

## Why these tests are a separate group

The ARA SDK contract for `ARAPlugInExtensionInstance` is bidirectional:

> Plug-ins **must provide all interfaces that have been requested by the host through
> the role assignment**, and suppress interfaces explicitly excluded by the roles — e.g.
> if the host did not assign kARAEditorRendererRole even it was known,
> editorRendererInterface will be NULL.

If an interface for a role the host did assign is missing, the host receives NULL and crashes in
its own code at the moment it really uses it. Observed with Cubase 15: roles `[editor,view]` were
assigned, and the `editorViewInterface` we returned was NULL (`EDITOR_VIEW` was missing from
`supported`). The crash was inside `araservice.dll`, 7 ms after `IEditController::createView`,
when the host was about to notify the selection through the view role ("Selection and hiding of
host entities is communicated to editor view plug-ins").

## Reverse direction

The most common mistake when widening `supported` is to "fill in every role", which makes the host
believe we took on a role it never asked for. The reverse test pins that.
