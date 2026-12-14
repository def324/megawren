#!/bin/sh
# Scans CycloneDX SBOMs with Grype and fails on high or critical
# vulnerabilities that already have a fix.
#
#   sh scripts/scan-sboms.sh DIR VERSION
#
# It first scans .github/grype-canary.json, which lists known-vulnerable
# versions of an Alpine package, a CPE-identified C library, and a crate. A
# clean result counts only if all three of those are caught.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
dir=$(cd "$1" && pwd)
version=${2:?expected release version}
for cpu in aarch64 x86_64; do
    for platform in apple-darwin unknown-linux-musl; do
        name="megawren-$version-$cpu-$platform.cdx.json"
        if [ ! -s "$dir/$name" ]; then
            echo "scan-sboms: missing or empty $name" >&2
            exit 1
        fi
    done
done

grype() {
    docker run --rm -v "$dir:/sboms:ro" -v "$root/.github:/fixtures:ro" -v grype-db:/root/.cache/grype \
        anchore/grype:v0.121.2@sha256:6a36234da13f9faa327306ac0b3dab3405cfa2b4eb20c8f904125a8707863913 "$@"
}

found=$(grype sbom:/fixtures/grype-canary.json -o json | jq -r '[.matches[].artifact.name] | unique | join(" ")')
for name in openssl-libs-static curl smallvec; do
    case " $found " in
        *" $name "*) ;;
        *) echo "scan-sboms: Grype missed the known-vulnerable $name in the canary SBOM" >&2; exit 1 ;;
    esac
done
echo "Grype catches known vulnerabilities in Alpine packages, CPE-identified libraries, and crates."

status=0
for sbom in "$dir"/*.cdx.json; do
    echo "== $(basename "$sbom")"
    grype "sbom:/sboms/$(basename "$sbom")" --only-fixed --fail-on high || status=1
done
exit $status
