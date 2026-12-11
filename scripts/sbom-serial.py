#!/usr/bin/env python3
"""Gives a CycloneDX JSON SBOM a deterministic `serialNumber` and validates it.

cargo-cyclonedx leaves out `serialNumber` when SOURCE_DATE_EPOCH is set (reproducible
output), but GitHub's SBOM attestation (actions/attest) only accepts CycloneDX documents
that carry `bomFormat`, `specVersion` and `serialNumber`. The serial number is a UUID v5
of the release tag and commit, so the same release always gets the same SBOM bytes.

Usage: sbom-serial.py <sbom.cdx.json> <tag> <commit-sha>

An existing valid `serialNumber` is kept. Exits non-zero, without writing, when the file
is not a CycloneDX JSON document or its serial number is malformed.
"""

import json
import re
import sys
import uuid

# CycloneDX 1.x schema pattern for `serialNumber`.
SERIAL_RE = re.compile(
    r"^urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"
)


def serial_for(tag: str, sha: str) -> str:
    return "urn:uuid:" + str(uuid.uuid5(uuid.NAMESPACE_URL, f"urn:hespa-sbom:{tag}:{sha}"))


def problems(bom: object) -> list:
    if not isinstance(bom, dict):
        return ["the document is not a JSON object"]
    found = []
    if bom.get("bomFormat") != "CycloneDX":
        found.append("`bomFormat` is not `CycloneDX`")
    if not isinstance(bom.get("specVersion"), str) or not bom.get("specVersion"):
        found.append("`specVersion` is missing")
    serial = bom.get("serialNumber")
    if not isinstance(serial, str) or not SERIAL_RE.match(serial):
        found.append(f"`serialNumber` is missing or malformed: {serial!r}")
    return found


def main(argv: list) -> int:
    if len(argv) != 4 or not argv[2] or not argv[3]:
        print("usage: sbom-serial.py <sbom.cdx.json> <tag> <commit-sha>", file=sys.stderr)
        return 2
    path, tag, sha = argv[1], argv[2], argv[3]
    try:
        with open(path, encoding="utf-8") as f:
            bom = json.load(f)
    except (OSError, ValueError) as err:
        print(f"error: cannot read {path}: {err}", file=sys.stderr)
        return 1
    if isinstance(bom, dict) and "serialNumber" not in bom:
        # Keep the usual key order: bomFormat, specVersion, serialNumber, version, ...
        ordered = {}
        for key, value in bom.items():
            ordered[key] = value
            if key == "specVersion":
                ordered["serialNumber"] = serial_for(tag, sha)
        ordered.setdefault("serialNumber", serial_for(tag, sha))
        bom = ordered
    found = problems(bom)
    if found:
        for problem in found:
            print(f"error: {path}: {problem}", file=sys.stderr)
        return 1
    with open(path, "w", encoding="utf-8") as f:
        json.dump(bom, f, indent=2, ensure_ascii=False)
        f.write("\n")
    print(f"{path}: bomFormat={bom['bomFormat']} specVersion={bom['specVersion']} "
          f"serialNumber={bom['serialNumber']}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
