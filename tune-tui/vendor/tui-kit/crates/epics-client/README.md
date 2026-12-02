# epics-client

PV Access adapter for epics-tui. Built on `pvxs-sys`. Requires at build time:

- `EPICS_BASE` set to a built EPICS Base tree (PVXS build-deps on it).
- `EPICS_PVXS` (or `PVXS_DIR` / `PVXS_BASE`) set to a built PVXS install.
- `EPICS_HOST_ARCH` (auto-detected on most systems; `linux-x86_64` on Debian).
- C++17 toolchain.

At runtime, `libpvxs.so` and the EPICS Base shared libs it links against
must be reachable via `LD_LIBRARY_PATH` or rpath. The project Dockerfile
handles all of this.
