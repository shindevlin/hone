"""Protected birds by country (Birderlands N7, Josh 16 Nov 2026: "USA and El Salvador lists").

GET /api/birds/protected?country=SV  (also /api/v1/birds/protected, lookup class)
  -> {"country","source","source_url","built","species":[{"latin","aliases":[...],"status":"endangered|threatened",
      "listings":[{"listed_as","status",...}]}]}
  A country with no list yet -> {"country","species":[],"status":"no list yet","lists":[...countries with one]}.
GET /api/birds/protected?country=SV&latin=Amazona%20albifrons  -> {"country","latin","protected":true|false,"entry"?}

The lists are files in protected/ built by tools/build_protected.py from the official sources (US: Endangered Species
Act via USFWS ECOS; SV: MARN Acuerdo 257 of 2023). Names are matched by the GBIF accepted name or any alias.
"""
import json, os

DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "protected")
_cache = {}


def _load(cc):
    p = os.path.join(DIR, cc + ".json")
    try:
        m = os.path.getmtime(p)
    except OSError:
        return None
    c = _cache.get(cc)
    if not c or c[0] != m:
        body = json.load(open(p, encoding="utf-8"))
        idx = {}
        for s in body["species"]:
            for n in [s["latin"]] + s.get("aliases", []):
                idx[n.lower()] = s
        _cache[cc] = c = (m, body, idx)
    return c


def countries():
    try:
        return sorted(f[:-5] for f in os.listdir(DIR) if f.endswith(".json"))
    except OSError:
        return []


def protected(a):
    cc = str(a.get("country", "")).upper()
    if len(cc) != 2 or not cc.isalpha():
        raise ValueError("country must be an ISO-3166 two-letter code")
    c = _load(cc)
    if a.get("latin"):
        latin = str(a["latin"]).strip()
        e = c[2].get(latin.lower()) if c else None
        return {"country": cc, "latin": latin, "protected": bool(e), **({"entry": e} if e else {}),
                **({} if c else {"status": "no list yet"})}
    if not c:
        return {"country": cc, "species": [], "status": "no list yet", "lists": countries()}
    return c[1]
