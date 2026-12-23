# Golden vectors — douyin sign engine (T 1.2)

> **Crate-side twin (T2):** this directory is the `douyin-api` crate's copy of
> the application suite's golden tables (`src-tauri/tests/fixtures/golden/sign/`
> in the repository root). Both copies carry the same rows through the T2/T3
> transition — the crate and the in-tree sign modules are two implementations
> of the same algorithms, both pinned against these reference rows; T4 deletes
> the twin together with the in-tree modules. Keep the two directories in
> sync (same row counts, same content) until then.

Byte-exact input/output tables for the four douyin signature algorithms plus
the ms_token fallback generator. Each row pins **fixed inputs → expected
output** produced by running the Python reference implementation
([jiji262/douyin-downloader](https://github.com/jiji262/douyin-downloader),
MIT License — local copy at `D:\OpenSource\jiji262\douyin-downloader`) on this
machine. The Rust port must reproduce every `expected` field byte for byte.

Layout: **one JSON table per algorithm** (`tests/fixtures/golden/sign/` is the
per-task home the phase-1 package assigns; the generic one-case-per-file
pairing convention in `fixtures/README.md` is intentionally not used here —
the phase doc asks for per-algorithm comparison tables). The Rust side reads
them table-driven from this crate's `tests/sign_golden.rs`.

| File | Algorithm | Reference module | Rows |
|------|-----------|------------------|------|
| `websign.json` | `x-secsdk-web-signature` (Argus gate) | `utils/websign.py` → `web_signature`, `sign_web_url` | 9 + 4 URL rows |
| `xbogus.json` | `X-Bogus` (web API) | `utils/xbogus.py` → `XBogus.build` | 7 |
| `xgorgon.json` | `X-Gorgon` 0404 (App API) | `utils/xgorgon.py` → `x_gorgon` | 9 |
| `abogus.json` | `a_bogus` | `utils/abogus.py` → `ABogus.generate_abogus` | 8 |
| `ms_token.json` | msToken fallback composition | `auth/ms_token_manager.py` → `MsTokenManager.gen_false_ms_token` | 2 |

All inputs are **fabricated** — no real cookie, token, or account value
appears anywhere in these files.

## Determinism pinning

Every nondeterministic source in the reference is pinned before recording, so
Rust and Python can be compared byte for byte:

- **websign**: salt-free by design — the salt is an input of the vector
  (`salt` column). Rows `salt_*` use a second fabricated salt to prove the
  engine reads it from config instead of a compiled-in constant.
- **XBogus**: `utils.xbogus.time.time()` shimmed to return the vector's
  `timestamp` (`XBogus.build` calls it exactly once).
- **XGorgon**: `khronos` is already an explicit argument of `x_gorgon` — no
  patching needed.
- **ABogus**: `utils.abogus.time` shimmed to two pinned wall-clock floats
  (`start_ms` / `end_ms` in the vector; the shim uses `.5`/`.75` fractions so
  `int(t * 1000)` is exact in binary floating point), and `utils.abogus.random`
  shimmed to three pinned `random.random()` floats. The `random_values` column
  records the `int(r * 10000)` draws the algorithm actually consumed, which is
  what the Rust side replays.
- **ms_token**: `random.seed(<fixed seed>)` before `gen_false_ms_token()`; the
  `picks` column records the alphabet indices drawn (the byte-exact replay
  interface for the composition logic), the `alphabet` field pins the alphabet.

The ABogus rows also pin `fp` (browser fingerprint) and `user_agent`
explicitly, because `ABogus()` generates a random fingerprint when they are
omitted.

## Regeneration

Dev-time only: run the reference implementation as a **library** on this
machine (Python 3.13; `pip install gmssl pyyaml`), never its main program, and
never from inside the Rust build/test chain — the shipped app is pure Rust
single-process, Python is only the generator of these fixtures.

`python` script (kept outside the repo; adapted from the one used to produce
the current files — adjust `REF`/`OUT` if the paths move):

```python
import importlib.util, json, random, string, sys
from pathlib import Path

REF = Path(r"D:\OpenSource\jiji262\douyin-downloader")   # reference copy
OUT = Path(__file__).resolve().parents[4] / "src-tauri/tests/fixtures/golden/sign"
sys.path.insert(0, str(REF))                            # auth.ms_token_conf import

def load(name, relpath):                               # import modules as a library
    spec = importlib.util.spec_from_file_location(name, REF / relpath)
    mod = importlib.util.module_from_spec(spec); sys.modules[name] = mod
    spec.loader.exec_module(mod); return mod

websign = load("dy_websign", "utils/websign.py")        # web_signature / sign_web_url
xbogus_mod = load("dy_xbogus", "utils/xbogus.py")      # XBogus.build
xgorgon = load("dy_xgorgon", "utils/xgorgon.py")       # x_gorgon
abogus_mod = load("dy_abogus", "utils/abogus.py")      # ABogus.generate_abogus
ms_manager = load("dy_ms_token_manager", "auth/ms_token_manager.py")

class FakeTime:    # pinned time.time()
    def __init__(self, values): self.values = list(values)
    def time(self): return self.values.pop(0)

class FakeRandom:  # pinned random.random(), records int(r*10000) draws
    def __init__(self, values): self.values = list(values); self.drawn = []
    def random(self):
        v = self.values.pop(0); self.drawn.append(int(v * 10000)); return v

# For each vector:
#   websign: optionally re-point websign.SECSDK_SALT to the vector's salt,
#            then call web_signature(uifid, timestamp, query) /
#            sign_web_url(url, uifid=..., verify_fp=..., timestamp=...).
#   xbogus:  xbogus_mod.time = FakeTime([float(timestamp)]);
#            XBogus(user_agent=ua).build(url) -> (signed_url, xb, ua).
#   xgorgon: x_gorgon(query, khronos, body=body, cookie=cookie).
#   abogus:  abogus_mod.time = FakeTime([start_t, end_t]);
#            abogus_mod.random = FakeRandom([r1, r2, r3]);
#            signer = ABogus(fp=fp, user_agent=ua);
#            signer.salt = salt; signer.crypto_utility.salt = salt  # both copies!
#            signer.generate_abogus(params, body) -> (params_out, abogus, ...).
#   ms_token: random.seed(fixed); MsTokenManager.gen_false_ms_token();
#            picks = [alphabet.index(c) for c in token[:-2]].
```

Write each table with `json.dumps(payload, ensure_ascii=False, indent=2)`
(UTF-8, LF, trailing newline). The current files were generated on
2026-12-03 with the fixed inputs visible in the JSON rows themselves
(salts: `A96D855A…E4E` / `B7F1E2D3…F1A3`; ABogus timestamps
`1735000000500/1735000000750`; random draws `[1234, 5678, 9000]`).

## Change policy

Golden tables change only together with the behavior under test, in the same
commit, with the reason stated. Salt rotation by the platform **is** such a
change: ship it as a fixture update + `sign_config.toml` update in one commit.
