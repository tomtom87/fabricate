#!/bin/sh
# Make a quickstart factory (docs/quickstart.md): a demo project with its own
# git history and a local bare remote, the scripted tools, and the config.
# Usage: scripts/quickstart-setup.sh <new empty directory>
set -eu
dest=${1:?usage: quickstart-setup.sh <new empty directory>}
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$dest"
if [ -n "$(ls -A "$dest")" ]; then
  echo "quickstart-setup: $dest is not empty" >&2
  exit 1
fi
cp -R "$here/examples/quickstart/fabricate.toml" "$here/examples/quickstart/tools" \
  "$here/examples/quickstart/settle" "$dest/"
cp -R "$here/examples/quickstart/project" "$dest/checkout"
cd "$dest/checkout"
git init -q -b main
git config user.name "Demo"
git config user.email "demo@example.com"
git add .
git commit -q -m "demo project"
git init -q --bare -b main ../remote.git
git remote add origin "$(cd .. && pwd)/remote.git"
git push -q origin main
echo "quickstart factory ready in $dest"
