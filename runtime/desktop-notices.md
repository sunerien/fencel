# Desktop image components

Fencel runs separate programs under their original terms. The application
license applies to Fencel's code. The build appends an inventory from every
additional locked Alpine package and a link to the exact upstream packaging
recipe. The installed inventory and SBOM also cover the base image.

| Component | Packaged license | Use |
| --- | --- | --- |
| [TigerVNC](https://github.com/TigerVNC/tigervnc) | GPL-2.0-or-later | X server and private framebuffer |
| [JWM](https://joewing.net/projects/jwm/) | MIT | Window management |
| [Dillo](https://dillo-browser.github.io/) | GPL-3.0-or-later | Static HTML browser |
| Xfe | GPL-2.0-only | Files inside the guest |
| [XTerm](https://invisible-island.net/xterm/xterm.html) | MIT | Guest terminal |
| [libseccomp](https://github.com/seccomp/libseccomp) | LGPL-2.1-or-later | Additional browser restrictions |
| [DejaVu fonts](https://dejavu-fonts.github.io/License.html) | Bitstream Vera and DejaVu terms | Guest UI and monospace fonts |

## Before distribution

Include upstream copyright, attribution, permission and warranty notices and
the applicable license texts. Provide the corresponding sources, build
scripts and patches as required by the [GPL v2](https://spdx.org/licenses/GPL-2.0-only.html),
[GPL v3](https://spdx.org/licenses/GPL-3.0-or-later.html), LGPL and other
component terms. Keep the LGPL libraries replaceable. Check custom terms,
fonts, icons and transitive dependencies against the exact installed image.
The package inventory and recipe links alone do not fulfill these duties.
Do not publish an image until its complete notice and source bundle has been
reviewed. Local verification does not authorize redistribution.

## Additional inputs and upstream recipes
