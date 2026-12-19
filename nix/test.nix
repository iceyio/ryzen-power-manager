# The module on a VM: QEMU's CPU is no Ryzen, so this checks the install,
# not power limits.
self:
{
  name = "ryzen-power-manager";

  nodes.machine = {
    imports = [ self.nixosModules.default ];
    services.ryzen-power-manager = {
      enable = true;
      iomemRelaxed = true;
    };
    users.users.alice = {
      isNormalUser = true;
      extraGroups = [ "tdp" ];
    };
  };

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.succeed("tdpctl --version")
    machine.succeed("test -f /etc/ryzen-power-manager/config.toml")
    machine.succeed("test ! -L /etc/ryzen-power-manager/config.toml")
    machine.succeed("test -w /etc/ryzen-power-manager/config.toml")
    # QEMU's CPU is unsupported unless forced.
    machine.succeed("sed 's/^force = false/force = true/' /etc/ryzen-power-manager/config.toml >/tmp/forced.toml")
    machine.succeed("tdpctl check-config /tmp/forced.toml")
    machine.succeed("grep -q iomem=relaxed /proc/cmdline")
    machine.succeed("systemctl is-enabled tdpd.service")
    machine.succeed("id -nG alice | grep -qw tdp")
    machine.succeed("grep -q /nix/store/.*/bin/tdpctl /run/current-system/sw/share/polkit-1/actions/io.github.iceyio.ryzen-power-manager.policy")
    machine.succeed("systemctl cat tdpd.service | grep -q '^ExecStart=/nix/store/.*/bin/tdpd$'")
    machine.succeed("test -e /etc/xdg/autostart/tdp-tray.desktop")
    machine.fail("tdpctl uninstall --yes")
  '';
}
