"""The old-schema producer of the M4 release fixture (docs/adr/ADR-042.md decision 6, `old_schema_producer`): the
pre-003 product commit whose own writer builds the 002 fixture, its tree, and the sha256 of its 002 migration and its
Cargo.lock. A member of the fixture identity file set: changing it is a reviewed code change and a new fixture."""

PIN = {
    'commit': 'cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2',
    'tree': '0a76ea48c6cef443956de61a17e5dc9a9c57c59d',
    'sql_002_sha256': '950b4e57403d8fca46625ff9def64987f0494134e1884b60d266ccab7174865b',
    'cargo_lock_sha256': '1e745cf42c9f5b03d83a425ebfd93b11e0bae5d1c68174ec42e9f025db0d0098',
}
