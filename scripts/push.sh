#!/bin/bash

set -euo pipefail

git push
git checkout cloud
git merge devel
git push
git checkout devel
# The push to cloud starts nothing
echo "Once the devel run is good, deploy with: gh workflow run ci.yml --ref cloud"
