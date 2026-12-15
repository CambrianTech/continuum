import re

def resolve(path, expect):
    text = open(path, encoding="utf-8").read()
    pat = re.compile(r"^<{7} [^\n]*\n.*?^={7}\n(.*?)^>{7} [^\n]*\n", re.M | re.S)
    out, n = pat.subn(lambda m: m.group(1), text)
    assert n == expect, path + " expected hunks " + str(expect) + " got " + str(n)
    assert ("<" * 7) not in out and (">" * 7) not in out, path + " markers remain"
    open(path, "w", encoding="utf-8", newline="").write(out)
    print(path.split("/")[-1], "resolved hunks:", n)

resolve("Cargo.toml", 2)
resolve("Cargo.lock", 15)
print("toml new-rev lines:", open("Cargo.toml", encoding="utf-8").read().count("334463945d"))
print("lock new-rev refs:", open("Cargo.lock", encoding="utf-8").read().count("334463945d"))
