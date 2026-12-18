"""Protected birds by country (N7): the built lists load, names and aliases match, unknown countries say so.
Usage: python3 test_protected.py"""
import hone_protected as P

ok = 0


def check(name, cond):
    global ok
    assert cond, name
    ok += 1
    print("ok", name)


check("both lists are there", {"SV", "US"} <= set(P.countries()))
sv = P.protected({"country": "sv"})
check("SV: Acuerdo 257, 45 birds", "257" in sv["source"] and len(sv["species"]) == 45)
check("SV: every entry endangered or threatened",
      all(s["status"] in ("endangered", "threatened") for s in sv["species"]))
check("SV: Amazona albifrons is endangered", P.protected({"country": "SV", "latin": "Amazona albifrons"})["entry"]["status"] == "endangered")
check("SV: the listed name works as an alias", P.protected({"country": "SV", "latin": "Psittacara holochlorus"})["protected"])
check("SV: a common bird is not protected", not P.protected({"country": "SV", "latin": "Turdus grayi"})["protected"])
us = P.protected({"country": "US"})
check("US: ESA birds, dozens", "Endangered Species Act" in us["source"] and len(us["species"]) > 50)
check("US: whooping crane listed as a whole species", P.protected({"country": "US", "latin": "Grus americana"})["entry"]["whole_species"])
v = P.protected({"country": "US", "latin": "Vireo bellii"})["entry"]
check("US: Bell's vireo only through a subspecies", v["whole_species"] is False and any("pusillus" in l["listed_as"] for l in v["listings"]))
check("US: a foreign ESA species is not in the US list", not P.protected({"country": "US", "latin": "Accipiter fasciatus"})["protected"])
x = P.protected({"country": "GT"})
check("no list yet for other countries", x["species"] == [] and x["status"] == "no list yet" and "SV" in x["lists"])
try:
    P.protected({"country": "USA"}); check("bad country refused", False)
except ValueError:
    check("bad country refused", True)
print(f"ALL {ok} PROTECTED TESTS PASSED")
