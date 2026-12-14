# Session model selection origin

Controller threads created by the Rust runtime record whether `currentModelId` came from the build default or an explicit `/model` selection. The source field is excluded from public thread tags. Explicit selections are preserved across restart, including an explicit choice of the same model as the build default. Factory model selections continue to use `factoryModelSelection` and the shared session policy.

Older rows have no source field. A nonempty `currentModelId` that differs from the configured build default is treated as a legacy explicit selection. A row whose `currentModelId` equals the build default is ambiguous because the original format records no distinction between an untouched default and an explicit selection of that same model. The runtime fails closed for that row instead of silently routing it to a different environment fallback. Re-selecting the model through the controller writes the source marker. This restored-row ambiguity remains a compatibility gap.

The app unit tests cover default versus explicit same-as-default, factory pack selection, legacy non-default selection, and ambiguous legacy default metadata. The original `session-model-turn.json` fixture remains byte-for-byte unchanged.
