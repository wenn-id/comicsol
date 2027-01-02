# Structured Error Taxonomy

Every `comic-sol --json` failure emits a single JSON envelope:

```json
{
  "command": "<subcommand>",
  "data": null,
  "error": {
    "code": "CS-<NAMESPACE>-<NNN>",
    "category": "<category>",
    "message": "<human summary>",
    "reason": "<cause>",
    "recovery": "<next action>",
    "command": "<subcommand>"
  },
  "ok": false
}
```

Error codes are append-only public API defined in
[`rust/status/src/contract.rs`](../rust/status/src/contract.rs).

| Code | Category | Exit Code | Meaning |
| --- | --- | ---: | --- |
| `CS-CLI-001` | `invalid-request` | 2 | Invalid CLI flags, missing required arguments, or conflicting options |
| `CS-PROJ-001` | `invalid-data` | 2 | Invalid project data, unsupported schema version, or invalid state transition |
| `CS-PROJ-002` | `not-found` | 1 | Required project file or directory does not exist |
| `CS-PROJ-003` | `permission-denied` | 1 | Filesystem permission error accessing project or output root |
| `CS-PROJ-004` | `io-error` | 1 | Filesystem I/O or lock timeout error |
| `CS-SEC-001` | `security-error` | 2 | Path traversal, symlink/reparse point, or root containment violation |
| `CS-SEC-002` | `security-error` | 2 | Input exceeded JSON byte/depth/entry/string cap, raster size/pixel limit, or journal cap |
| `CS-QA-001` | `quality-error` | 2 | Validation failed or required panel/page QA record is missing, failing, or stale |
| `CS-IMG-001` | `image-error` | 2 | Unreadable, unsupported, or pixel-limit-exceeded image input during normalization, lettering, or composition |
| `CS-FONT-001` | `font-error` | 2 | Invalid font configuration, script mapping, or missing glyph coverage |
| `CS-EXPORT-001` | `export-error` | 2 | PDF export or verification failure |
| `CS-HANDOFF-001` | `handoff-contract-error` | 2 | Handoff manifest, batch, job, scope digest, or contract violation |
| `CS-HANDOFF-002` | `handoff-archive-error` | 2 | Unsafe, corrupt, mismatched, or clobbering `.comic-sol-handoff` archive (or quarantined journals during export) |
| `CS-HANDOFF-003` | `handoff-result-error` | 2 | Rejected handoff result raster or receipt (Studio gateway also returns structured `error.issues[]` preserving `"result raster:"` findings) |
| `CS-INSTALL-002` | `repair-failed` | 1 | Refused client MCP configuration write (e.g. symlinked config file or unsupported format) |
| `CS-INSTALL-003` | `rollback-failed` | 1 | Client configuration rollback could not be verified. Restore the reported backup. |
| `CS-MCP-001` | `invalid-request` | 2 | Invalid MCP tool parameter |
| `CS-MCP-002` | `internal-error` | 1 | Internal MCP tool failure |
| `CS-PROJ-005` | `internal-error` | 1 | Unexpected internal or skill-verification error |

## Request limits

A JSON object key has the same 65,536-character ceiling as a value. Studio
returns `CS-SEC-002` for document limits and a null request ID when the frame
cannot be trusted. Reopen the transport after an oversized frame. Malformed
JSON is a separate invalid-request condition. Never echo a rejected body.
