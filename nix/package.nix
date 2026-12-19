{
  lib,
  rustPlatform,
  ryzenadj,
  libGL,
  libxkbcommon,
  wayland,
  vulkan-loader,
  libx11,
  libxcursor,
  libxi,
  libxrandr,
}:

rustPlatform.buildRustPackage {
  pname = "ryzen-power-manager";
  inherit ((lib.importTOML ../Cargo.toml).workspace.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../install.sh
      ../packaging
      ../tests
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # tdpd and tdp-gui look for ryzenadj where the .deb and .rpm bundle it;
  # point them at nixpkgs' copy. The units and the polkit action name /usr/bin.
  postPatch = ''
    substituteInPlace crates/tdp-core/src/lib.rs \
      --replace-fail '"/usr/libexec/ryzen-power-manager/ryzenadj"' '"${lib.getExe ryzenadj}"'
    substituteInPlace packaging/tdpd.service packaging/tdp-tray.service \
      packaging/io.github.iceyio.ryzen-power-manager.policy \
      --replace-fail /usr/bin/ $out/bin/
  '';

  postInstall = ''
    install -Dm644 packaging/tdpd.service -t $out/lib/systemd/system
    install -Dm644 packaging/tdp-tray.service -t $out/lib/systemd/user
    install -Dm644 packaging/config.toml -t $out/share/ryzen-power-manager
    # The module links it into /etc/xdg/autostart when the tray is on.
    install -Dm644 packaging/tdp-tray.desktop -t $out/share/ryzen-power-manager
    install -Dm644 packaging/tdp-gui.desktop -t $out/share/applications
    install -Dm644 packaging/io.github.iceyio.ryzen-power-manager.policy -t $out/share/polkit-1/actions
    install -Dm644 crates/tdp-tray/assets/ryzen-power-manager.png -t $out/share/icons/hicolor/256x256/apps
  '';

  # tdp-gui loads its window and graphics libraries at run time.
  postFixup = ''
    patchelf --add-rpath ${
      lib.makeLibraryPath [
        libGL
        libxkbcommon
        wayland
        vulkan-loader
        libx11
        libxcursor
        libxi
        libxrandr
      ]
    } $out/bin/tdp-gui
  '';

  meta = {
    description = "Power limits, tray and settings window for AMD Ryzen mobile APUs";
    homepage = "https://github.com/iceyio/ryzen-power-manager";
    changelog = "https://github.com/iceyio/ryzen-power-manager/blob/main/CHANGELOG.md";
    license = with lib.licenses; [
      mit
      asl20
    ];
    mainProgram = "tdpctl";
    platforms = [ "x86_64-linux" ];
  };
}
