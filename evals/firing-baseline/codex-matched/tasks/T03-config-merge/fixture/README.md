# load_config

`load_config(path)` reads a JSON object from `path` and merges it over the module-level `DEFAULTS`:
- a key present in the JSON wins over the default
- when both the default and the JSON value for a key are objects, merge them key by key (JSON keys win, default keys not mentioned are kept)
- keys only in the JSON are included; keys only in DEFAULTS are kept
- do not mutate `DEFAULTS`
