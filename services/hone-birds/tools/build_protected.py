"""Build the protected-bird lists Hone serves at /api/birds/protected?country= (Birderlands N7, Josh 16 Nov 2026:
"USA and El Salvador lists"). Writes protected/US.json and protected/SV.json next to the indexer.

- US: Endangered Species Act, birds listed Endangered or Threatened (USFWS ECOS export), domestic entries only
  (a US range on file, or a listing scope naming the U.S.A.). Subspecies and population listings are kept with their
  scope under the species they belong to; "whole_species" says whether the species itself is listed everywhere
  (false for e.g. Least Bell's vireo under Vireo bellii), so a consumer can hide only what the law lists.
- SV: MARN Acuerdo No. 257, Listado Oficial de Especies de Vida Silvestre Amenazadas o en Peligro de Extinción,
  Diario Oficial No. 194, Tomo 441, 18 Oct 2023 (it replaces Acuerdo 74 of 2015). Birds section transcribed from the
  FAOLEX copy (els231367.pdf), OCR slips corrected.
Every name is matched to the GBIF backbone, which is what Hone's ranges use; the GBIF accepted name and the listed name
are both given (aliases) so a lookup by either works.

Usage: python3 build_protected.py   (network: ecos.fws.gov, api.gbif.org)"""
import json, os, re, time, urllib.parse, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "protected")
UA = {"User-Agent": "hone-birds/1 (honemesh.net)"}

ECOS = ("https://ecos.fws.gov/ecp/pullreports/catalog/species/report/species/export?format=json&columns="
        + urllib.parse.quote("/species@cn,sn,status,desc,listing_date,range_envelope,gn")
        + "&filter=" + urllib.parse.quote("/species@gn = 'Birds'"))

# MARN Acuerdo 257 (2023), AVES: (listed name, category)
SV_257 = [
    ("Cairina moschata", "En Peligro"), ("Nomonyx dominicus", "En Peligro"), ("Penelope purpurascens", "En Peligro"),
    ("Penelopina nigra", "En Peligro"), ("Crax rubra", "En Peligro"), ("Jabiru mycteria", "En Peligro"),
    ("Sarcoramphus papa", "En Peligro"), ("Spizaetus tyrannus", "En Peligro"), ("Harpagus bidentatus", "Amenazada"),
    ("Accipiter striatus", "Amenazada"), ("Buteogallus urubitinga", "Amenazada"), ("Parabuteo unicinctus", "Amenazada"),
    ("Pseudastur albicollis", "En Peligro"), ("Hapalocrex flaviventer", "En Peligro"),
    ("Haematopus palliatus", "En Peligro"), ("Charadrius collaris", "En Peligro"), ("Charadrius nivosus", "En Peligro"),
    ("Charadrius wilsonia", "Amenazada"), ("Calidris canutus", "En Peligro"), ("Calidris pusilla", "Amenazada"),
    ("Sternula antillarum", "En Peligro"), ("Rynchops niger", "En Peligro"), ("Ciccaba nigrolineata", "En Peligro"),
    ("Aegolius ridgwayi", "Amenazada"), ("Strix fulvescens", "En Peligro"), ("Antrostomus carolinensis", "En Peligro"),
    ("Antrostomus vociferus", "En Peligro"), ("Lamprolaima rhami", "Amenazada"), ("Doricha enicura", "Amenazada"),
    ("Tilmatura dupontii", "Amenazada"), ("Selasphorus ellioti", "Amenazada"), ("Abeillia abeillei", "Amenazada"),
    ("Pharomachrus mocinno", "Amenazada"), ("Hylomanes momotula", "Amenazada"), ("Aspatha gularis", "Amenazada"),
    ("Campephilus guatemalensis", "Amenazada"), ("Eupsittula canicularis", "Amenazada"),
    ("Psittacara holochlorus", "En Peligro"), ("Psittacara strenuus", "Amenazada"), ("Brotogeris jugularis", "Amenazada"),
    ("Amazona albifrons", "En Peligro"), ("Amazona auropalliata", "En Peligro"),
    ("Grallaria guatimalensis", "En Peligro"), ("Vermivora chrysoptera", "Amenazada"),
    ("Setophaga chrysoparia", "En Peligro"),
]
SV_STATUS = {"En Peligro": "endangered", "Amenazada": "threatened"}


def get(url):
    for i in range(4):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=60) as r:
                return json.loads(r.read())
        except Exception:
            time.sleep(2 * (i + 1))
    raise RuntimeError("no answer from " + url)


def binomial(name):
    name = re.sub(r"\(=[^)]*\)", "", name)
    w = name.split()
    return " ".join(w[:2]) if len(w) >= 2 else name


_gbif = {}


def gbif_names(latin):
    """(accepted species name, [names Hone may see]) from the GBIF backbone."""
    if latin in _gbif:
        return _gbif[latin]
    m = get("https://api.gbif.org/v1/species/match?class=Aves&name=" + urllib.parse.quote(latin))
    names = {latin}
    acc = latin
    if m.get("matchType") in ("EXACT", "FUZZY") and m.get("speciesKey"):
        sp = get(f"https://api.gbif.org/v1/species/{m['speciesKey']}")
        acc = sp.get("canonicalName") or latin
        names.add(acc)
    _gbif[latin] = (acc, sorted(names))
    return _gbif[latin]


def us():
    rows = get(ECOS)["data"]
    out = {}
    for cn, sn, status, desc, date, env, _gn in rows:
        if status not in ("Endangered", "Threatened"):
            continue
        if not env and "U.S.A" not in (desc or "") and "American Samoa" not in (desc or "") and "Guam" not in (desc or ""):
            continue   # foreign species listed under the ESA
        listed = sn["value"] if isinstance(sn, dict) else str(sn)
        acc, names = gbif_names(binomial(listed))
        e = out.setdefault(acc, {"latin": acc, "aliases": set(), "status": "threatened", "listings": []})
        e["aliases"].update(names + [binomial(listed)])
        if status == "Endangered":
            e["status"] = "endangered"
        e["listings"].append({"listed_as": listed, "common": cn, "status": status.lower(), "scope": desc, "since": date})
        # The whole species is listed only when the listing is the binomial, wherever found. A subspecies or a
        # population (Puerto Rican sharp-shinned hawk, Least Bell's vireo) leaves the rest of the species unlisted.
        whole = len(re.sub(r"\(=[^)]*\)", "", listed).split()) == 2 and (desc or "").startswith("Wherever found")
        e["whole_species"] = e.get("whole_species", False) or whole
    return {"country": "US", "source": "U.S. Endangered Species Act: birds listed Endangered or Threatened (USFWS ECOS)",
            "source_url": "https://ecos.fws.gov/ecp/report/species-listings-by-tax-group?statusCategory=Listed&groupName=Birds",
            "species": _finish(out)}


def sv():
    out = {}
    for listed, cat in SV_257:
        acc, names = gbif_names(listed)
        e = out.setdefault(acc, {"latin": acc, "aliases": set(), "status": SV_STATUS[cat], "whole_species": True,
                                 "listings": []})
        e["aliases"].update(names)
        e["listings"].append({"listed_as": listed, "status": SV_STATUS[cat], "category": cat})
    return {"country": "SV", "source": "MARN Acuerdo No. 257 (Diario Oficial No. 194, Tomo 441, 18 Oct 2023), Listado "
            "Oficial de Especies de Vida Silvestre Amenazadas o en Peligro de Extinción, birds",
            "source_url": "https://faolex.fao.org/docs/pdf/els231367.pdf", "species": _finish(out)}


def _finish(out):
    res = []
    for e in sorted(out.values(), key=lambda x: x["latin"]):
        e["aliases"] = sorted(a for a in e["aliases"] if a != e["latin"])
        res.append(e)
    return res


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    for fn, body in (("SV.json", sv()), ("US.json", us())):
        body["built"] = time.strftime("%Y-%m-%d", time.gmtime())
        with open(os.path.join(OUT, fn), "w", encoding="utf-8") as f:
            json.dump(body, f, ensure_ascii=False, indent=1)
        print(fn, len(body["species"]), "species")
