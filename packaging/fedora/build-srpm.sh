#!/usr/bin/bash
# Run from the repository root. Only source preparation needs network access.
set -euo pipefail

outdir=$(realpath -m "${1:-build/srpm}")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$outdir"

commit=$(git rev-parse HEAD)
snapshot=$(git show -s --abbrev=12 --format=%ct.g%h "$commit")
git archive --prefix=mouse-master/ --format=tar.gz "$commit" > "$work/mouse-master.tar.gz"
tar -xzf "$work/mouse-master.tar.gz" -C "$work"
cd "$work/mouse-master"
cargo vendor --locked "$work/vendor" > /dev/null
tar --sort=name --mtime=@0 --owner=0 --group=0 -czf "$work/mouse-master-vendor.tar.gz" -C "$work" vendor
sed "s/^%global snapshot .*/%global snapshot $snapshot/" packaging/fedora/mouse-master.spec > "$work/mouse-master.spec"
rpmbuild -bs --define "_topdir $work" --define "_sourcedir $work" --define "_srcrpmdir $outdir" "$work/mouse-master.spec"
