# /etc/os-release fixtures

Copies of the fields that matter from each distribution's `/etc/os-release`:
`ID`, `ID_LIKE`, `NAME`, `PRETTY_NAME` and `VERSION_ID`. Only `ID` and
`ID_LIKE` decide anything; the rest is what the user reads. Versions are
from late 2024 and early 2025 and are not kept current.

`packaging/install.sh` reads one of these instead of the real file when
`WINGSUIT_OS_RELEASE` names it, and the tests in
`crates/wingsuit/src/onboard/distro.rs` parse each of them.
