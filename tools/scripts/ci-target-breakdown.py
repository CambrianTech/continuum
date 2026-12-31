#!/usr/bin/env python3
"""What a cargo target directory is made of: bytes and files by class, and how many variants of each
library it holds. Read-only. Usage: ci-target-breakdown.py <target-dir>"""
import collections
import os
import re
import sys

root = sys.argv[1]
OURS = ("continuum", "llama", "airc", "source_hygiene", "forge")
size = collections.Counter()
files = collections.Counter()
variants = collections.defaultdict(set)
variant_bytes = collections.Counter()
name = re.compile(r"^lib(?P<lib>.+)-(?P<hash>[0-9a-f]{16})\.(?P<ext>rlib|rmeta)$")
for directory, _, names in os.walk(root):
    rel = os.path.relpath(directory, root)
    parts = rel.split(os.sep)
    area = parts[1] if len(parts) > 1 and parts[0] in ("debug", "dev-fast", "release") else parts[0]
    for file in names:
        path = os.path.join(directory, file)
        try:
            n = os.lstat(path).st_size
        except OSError:
            continue
        key = area
        if area == "deps":
            m = name.match(file)
            stem = (m.group("lib") if m else file.lstrip("lib")).lower()
            whose = "ours" if stem.startswith(OURS) else "third-party"
            ext = file.rsplit(".", 1)[-1] if "." in file else "executable"
            if ext not in ("rlib", "rmeta", "d", "o", "so"):
                ext = "executable/other"
            key = f"deps {whose} {ext}"
            if m:
                variants[(whose, m.group("lib"))].add(m.group("hash"))
                variant_bytes[(whose, m.group("lib"))] += n
        size[key] += n
        files[key] += 1
total = sum(size.values())
print(f"{'GiB':>8} {'files':>8}  class")
for key, n in size.most_common(20):
    print(f"{n / 2**30:8.2f} {files[key]:8d}  {key}")
print(f"{total / 2**30:8.2f} {sum(files.values()):8d}  total")
for whose in ("ours", "third-party"):
    libs = [k for k in variants if k[0] == whose]
    print(f"{whose}: {len(libs)} libraries, {sum(len(variants[k]) for k in libs)} variants, "
          f"{sum(variant_bytes[k] for k in libs) / 2**30:.2f} GiB in rlib+rmeta")
print("largest libraries by bytes across their variants:")
for key, n in variant_bytes.most_common(15):
    print(f"{n / 2**30:8.2f} GiB  {len(variants[key]):3d} variants  {key[1]} ({key[0]})")
