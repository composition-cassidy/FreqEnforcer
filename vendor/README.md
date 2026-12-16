Third-party C++ built by `build.rs`.

- `world/`: WORLD vocoder by M. Morise (modified BSD, `world/LICENSE.txt`). Local change: the `randn` state in
  `matlabfunctions.cpp` is `thread_local`, because phrases render in parallel. Unused files removed.
- `rubberband/`: Rubber Band Library by Breakfast Quay (GPL-2.0-or-later, `rubberband/COPYING`). Unmodified; unused folders removed.
