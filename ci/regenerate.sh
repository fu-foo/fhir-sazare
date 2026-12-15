#!/usr/bin/env bash
# Every generated file, generated again from its published source, must be the
# file in the repository: a generator that no longer makes what is checked in,
# or a generated file edited by hand, fails here (CLAUDE.md, rule 1).
#
#   ci/regenerate.sh <work dir>
#
# Downloads the sources into <work dir>, runs each generator as its docstring
# says, over the files in the working tree, and fails on any difference
# (`git status`, so a file a generator adds counts too).
set -euo pipefail

work=$1
mkdir -p "$work"
repo=$(git rev-parse --show-toplevel)
cd "$repo"

fetch() { curl -sSfL --retry 5 --retry-delay 15 -o "$2" "$1"; }
package() {  # name version dir
  mkdir -p "$work/$3"
  fetch "https://packages.fhir.org/$1/$2" "$work/$3.tgz"
  tar -xzf "$work/$3.tgz" -C "$work/$3"
}

fetch https://hl7.org/fhir/R4/definitions.json.zip "$work/definitions.json.zip"
mkdir -p "$work/defs"
unzip -oq "$work/definitions.json.zip" -d "$work/defs"
defs=$work/defs
# The releases the validator loads (ci/validator-packages.txt, checked against it).
pinned() { python3 -I ci/validator_pins.py version "$1" ci/validator-packages.txt; }
package hl7.terminology "$(pinned hl7.terminology)" tho
package hl7.terminology.r4 "$(pinned hl7.terminology.r4)" tho-r4
package hl7.fhir.uv.extensions "$(pinned hl7.fhir.uv.extensions)" ext
package hl7.fhir.uv.extensions.r4 "$(pinned hl7.fhir.uv.extensions.r4)" ext-r4
package hl7.fhir.us.core 8.0.0 uscore

py() { python3 -I "$@"; }
s=sazare-core/structure
py $s/generate.py "$defs/profiles-resources.json" "$defs/profiles-types.json" > $s/r4.tsv
py $s/generate.py --primitives "$defs/profiles-types.json" > $s/r4-primitives.tsv
py $s/generate.py --bindings "$defs" > $s/r4-bindings.tsv
py $s/generate.py --code-systems "$defs" "$work/tho/package" "$work/tho-r4/package" \
  "$work/ext/package" "$work/ext-r4/package" > $s/code-systems.tsv
p=sazare-core/search-parameters
py $p/generate.py "$defs/search-parameters.json" > $p/r4.tsv
py $p/generate.py "$defs/search-parameters.json" "$work/uscore/package" > $p/us-core.tsv
py $p/targets.py "$defs/search-parameters.json" > $p/targets.tsv
py sazare-core/summary-elements/generate.py "$defs/profiles-resources.json" > sazare-core/summary-elements/r4.tsv
py sazare-core/compartment/generate.py "$defs/profiles-resources.json" "$defs/search-parameters.json" > sazare-core/compartment/patient.tsv
py sazare-core/profiles/generate.py "$work/uscore/package"

# What SMART App Launch and US Core require of a server that authorizes: the
# rows are the Inferno kits' requirement lists, at the releases named here; the
# `answer` column is written by hand and kept (ci/smart_requirements.py).
kits=https://raw.githubusercontent.com/inferno-framework
fetch "$kits/smart-app-launch-test-kit/v1.0.2/lib/smart_app_launch/requirements/generated/smart_stu2_2_requirements_coverage.csv" \
  "$work/smart-requirements.csv"
# us-core-test-kit 1.2.1 as of this commit.
fetch "$kits/us-core-test-kit/5e01e4eb0f3f3c2e57ad5f05862b4ce7cf9e5b80/lib/us_core_test_kit/requirements/generated/us_core_v800_requirements_coverage.csv" \
  "$work/us-core-requirements.csv"
py ci/smart_requirements.py generate "$work/smart-requirements.csv" "$work/us-core-requirements.csv"

generated="sazare-core ci/smart_requirements.tsv"
changed=$(git status --porcelain -- $generated)
if [ -n "$changed" ]; then
  echo "Generated files differ from what their generators make now:"
  echo "$changed"
  git --no-pager diff --stat -- $generated
  exit 1
fi
echo "Every generated file is what its generator makes."
