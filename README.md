<h1 align="center">KitWM</h1>
<p align="center">A Smithay Wayland compositor for Bwliss.</p>

<p align="center">
  <a href="https://github.com/bwliss/kitwm/blob/main/Cargo.toml">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/badge/version-v0.1.0.svg?variant=secondary&size=sm&mode=dark&logo=git">
      <img alt="Version" src="https://shieldcn.dev/badge/version-v0.1.0.svg?variant=secondary&size=sm&mode=light&logo=git">
    </picture>
  </a>
  <a href="https://github.com/bwliss/kitwm/actions/workflows/ci.yml">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/badge/CI-GitHub%20Actions.svg?variant=secondary&size=sm&mode=dark&logo=githubactions">
      <img alt="CI" src="https://shieldcn.dev/badge/CI-GitHub%20Actions.svg?variant=secondary&size=sm&mode=light&logo=githubactions">
    </picture>
  </a>
  <a href="LICENSE">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/badge/license-GPL--3.0--or--later.svg?variant=secondary&size=sm&mode=dark&logo=lu:scale">
      <img alt="License" src="https://shieldcn.dev/badge/license-GPL--3.0--or--later.svg?variant=secondary&size=sm&mode=light&logo=lu:scale">
    </picture>
  </a>
</p>

Use the [Bwliss installer](https://github.com/bwliss/bwliss) to install the desktop session. From the umbrella checkout, `make build-kit` builds KitWM, the file picker, and the `talkit` IPC client.

Run `kitwm -c gtk3-demo` from an existing desktop to try the nested SDL3 backend. Start `kitwm --drm` from a separate VT for direct display output. Kit uses hardware Vulkan, configures layouts and keybindings in Python, and can host X11 apps through XWayland.

See [the parity harness](scripts/parity/README.md) for nested checks and [NOTICE](NOTICE) for renderer credits.

for inquiries, contact hello@buwryy.net

<p align="center">made with ♡ by <a href="https://github.com/buwryme">buwryme</a></p>
