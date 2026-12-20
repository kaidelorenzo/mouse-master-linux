# COPR runs this target in its disposable source builder.
.PHONY: srpm
srpm:
	dnf -y install cargo git-core rpm-build cargo-rpm-macros systemd-rpm-macros tar gzip
	./packaging/fedora/build-srpm.sh "$(outdir)"
