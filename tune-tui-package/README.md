# Tune viewer release for CLX

## Build and pin the image

From the release checkout on the build host, build the Linux amd64 viewer
and record the source revision in the image.

```bash
repository=adregistry.fnal.gov/instrumentation/tune-tui
revision=$(git rev-parse HEAD)
tag="$repository:git-$revision"
docker build --platform linux/amd64 --build-arg VCS_REF="$revision" \
  -f Dockerfile.tune-tui -t "$tag" .
docker run --rm --network=none "$tag" --version
docker push "$tag"
docker image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$tag"
```

Install `scripts/launch-tune-tui` beside `tune-tui.image` on CLX. The pin
file has one line with the approved digest reference and the minimum free
scratch space in KiB. The minimum guard is 524288 KiB. Qualify each release on
CLX with a cold pull and an upgrade. Record the maximum additional disk usage
while both releases and the pull staging data are present. Set the guard at
or above that usage, leaving headroom for session files.

```text
adregistry.fnal.gov/instrumentation/tune-tui@sha256:<approved digest> 524288
```

## Run in Ghostty

From a Ghostty shell on CLX, run the installed `launch-tune-tui`. Press **F2**
for saved shots or **k** for turns 2–1,000. The default name server is the
Delivery Ring IOC at `10.200.12.21:5075`. Start a single noninteractive read
with `launch-tune-tui --once --range 2-1000 --depth 1`.

A pilot can supply `TUNE_TUI_IMAGE` with the approved digest reference and
`TUNE_TUI_MIN_FREE_KIB` with its scratch reserve. Registry authentication,
if needed, uses an existing login or `REGISTRY_AUTH_FILE` on the host. Set
`--ioc HOST:PORT` to point to an isolated fixture IOC.

The launcher uses the existing account directory under `/scratch/user-temp`.
Image layers, pull staging, Podman state and session files live in its
`tune-tui` subdirectory. The preferences directory under
`$XDG_CONFIG_HOME/tune-tui` or `~/.config/tune-tui` contains the viewer's
personal settings. Press **S** to save them. Each new release can reclaim
prior idle images from this dedicated cache. An active release retains its
image through the session.

Run `python3 scripts/test_tune_tui_launcher.py` for the launcher regression
checks. See the [viewer guide](../tune-tui/README.md) for keys, reads, and
refit diagnostics.
