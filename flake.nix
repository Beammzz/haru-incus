{
  description = "HaruIncus: hub, per-host agent and Flutter app for several Incus hosts";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      # Dev machines. Each can build both targets, the foreign one by true
      # cross-compilation (no emulation needed).
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      version = (nixpkgs.lib.importTOML ./backend/Cargo.toml).workspace.package.version;

      # What the build sees: the cargo workspace and the file its tests read.
      src = nixpkgs.lib.fileset.toSource {
        root = ./.;
        fileset = nixpkgs.lib.fileset.unions [
          ./backend
          ./docs/reference/openapi.json
        ];
      };

      # Build one binary of the cargo workspace in `backend/`.
      mkPackage = p: { crate, bin, doCheck }:
        p.rustPlatform.buildRustPackage {
          pname = bin;
          inherit version;
          inherit src;
          # The workspace is in `backend/`; the source also holds the committed
          # OpenAPI file, which a test compares with the generated one.
          buildAndTestSubdir = "backend";
          cargoRoot = "backend";
          cargoLock.lockFile = ./backend/Cargo.lock;
          cargoBuildFlags = [ "-p" crate ];
          cargoTestFlags = [ "-p" crate ];
          inherit doCheck;
          # The registry client needs TLS roots, even for the tests' plain HTTP.
          nativeCheckInputs = [ p.cacert ];
          # For AWS-LC, where its build doesn't come with the files for the target.
          nativeBuildInputs = [ p.buildPackages.cmake ];
          dontUseCmakeConfigure = true;
          preCheck = "export SFTP_SERVER=${p.buildPackages.openssh}/libexec/sftp-server";
          # nixpkgs' cargo hook points libsqlite3-sys at the system sqlite. We use
          # the bundled copy instead (one static binary, no host/target sqlite
          # mismatch when cross-compiling).
          preBuild = "export LIBSQLITE3_SYS_USE_PKG_CONFIG=0 AWS_LC_SYS_USE_SYSTEM=0";
          meta.mainProgram = bin;
        };

      hub = { crate = "server"; bin = "incus-ui"; };
      agent = { crate = "agent"; bin = "incus-ui-agent"; };

      # The Flutter web app, as the hub serves it from `web_dir`. CanvasKit and
      # the fonts stay local (`--no-web-resources-cdn`), which the hub's CSP needs.
      # `pubspec.lock.json` is `yq . pubspec.lock`; regenerate it when the lock changes.
      mkWeb = p:
        p.flutter.buildFlutterApplication {
          pname = "incus-ui-web";
          inherit version;
          src = nixpkgs.lib.fileset.toSource {
            root = ./frontend;
            fileset = nixpkgs.lib.fileset.unions [
              ./frontend/lib
              ./frontend/web
              ./frontend/assets
              ./frontend/pubspec.yaml
              ./frontend/pubspec.lock
              ./frontend/analysis_options.yaml
            ];
          };
          pubspecLock = nixpkgs.lib.importJSON ./frontend/pubspec.lock.json;
          targetFlutterPlatform = "web";
          flutterBuildFlags = [ "--no-web-resources-cdn" ];
        };

      # The files of the GitHub release of this version, by name, with their
      # hashes. The release workflow writes it, on the branch `stable` only
      # (docs/specs/spec-releases.md). Elsewhere everything is built from source.
      release =
        let file = ./nix/release.json;
        in if builtins.pathExists file then nixpkgs.lib.importJSON file else { version = null; };
      isRelease = release.version == version;
      asset = p: name:
        p.fetchurl {
          url = "https://github.com/Beammzz/haru-incus/releases/download/v${version}/${name}";
          hash = release.assets.${name};
        };

      # A static binary of the release, as it is.
      mkReleased = p: { bin, ... }:
        p.stdenvNoCC.mkDerivation {
          pname = bin;
          inherit version;
          src = asset p "${bin}-${p.stdenv.hostPlatform.system}";
          dontUnpack = true;
          dontFixup = true;
          installPhase = "install -Dm755 $src $out/bin/${bin}";
          meta.mainProgram = bin;
        };
      mkReleasedWeb = p:
        p.runCommand "incus-ui-web-${version}" { } ''
          mkdir $out
          tar -xzf ${asset p "incus-ui-web.tar.gz"} -C $out
        '';
    in
    {
      packages = forAllSystems (pkgs:
        let
          # On a host of the target arch these are the native packages.
          arm = pkgs.pkgsCross.aarch64-multiplatform;
          x86 = pkgs.pkgsCross.gnu64;
        in
        {
          # Native build, tests run.
          hub = mkPackage pkgs (hub // { doCheck = true; });
          agent = mkPackage pkgs (agent // { doCheck = true; });
          # The same without the tests.
          hub-nocheck = mkPackage pkgs (hub // { doCheck = false; });
          agent-nocheck = mkPackage pkgs (agent // { doCheck = false; });
          # What the NixOS modules install: the release's files on `stable`, else
          # built from source.
          hub-release = if isRelease then mkReleased pkgs hub else mkPackage pkgs (hub // { doCheck = false; });
          agent-release = if isRelease then mkReleased pkgs agent else mkPackage pkgs (agent // { doCheck = false; });
          web-release = if isRelease then mkReleasedWeb pkgs else mkWeb pkgs;
          # The same files for every arch.
          web = mkWeb pkgs;
          # Cross builds: tests are not run, the result may not execute here.
          hub-aarch64 = mkPackage arm (hub // { doCheck = false; });
          agent-aarch64 = mkPackage arm (agent // { doCheck = false; });
          hub-x86_64 = mkPackage x86 (hub // { doCheck = false; });
          agent-x86_64 = mkPackage x86 (agent // { doCheck = false; });
        });

      # NixOS modules: `services.incus-ui-hub` and `services.incus-ui-agent`.
      # Their packages default to `hub-release`, `agent-release` and `web-release`.
      nixosModules = {
        hub = import ./nix/modules/hub.nix self;
        agent = import ./nix/modules/agent.nix self;
      };

      # VM test: hub + agent + Incus on one node, enroll, the host goes online,
      # shells on the host and in a container. Only build it for the machine's
      # own arch. `modules` is the whole test. Without KVM it takes over 20
      # minutes, so `modules-<name>` are its parts, to run side by side.
      checks = forAllSystems (
        pkgs:
        let
          modules =
            name: args:
            pkgs.testers.runNixOSTest (import ./nix/tests/modules.nix self ({ inherit name; } // args));
        in
        {
          modules = modules "modules" { };
          ota = pkgs.testers.runNixOSTest (import ./nix/tests/ota.nix self);
        }
        // builtins.mapAttrs (name: parts: modules name { inherit parts; }) {
          modules-shells = [ "shells" ];
          modules-host = [ "host" "updates" ];
          modules-projects = [ "projects" ];
          modules-apps = [ "apps" ];
          modules-images = [ "images" ];
        }
      );

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            rust-analyzer
            flutter
            sqlite
            pkg-config
            cmake
          ];
          # As `mkPackage` does: the copies in the crates, not those of the system.
          LIBSQLITE3_SYS_USE_PKG_CONFIG = "0";
          AWS_LC_SYS_USE_SYSTEM = "0";
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          # For the agent's tests: it isn't on the PATH.
          SFTP_SERVER = "${pkgs.openssh}/libexec/sftp-server";
          # Lets plain `dart run` (e.g. `dart run swagger_parser`) resolve the
          # Flutter SDK packages of a Flutter project.
          shellHook = ''
            export FLUTTER_ROOT="$(dirname "$(dirname "$(readlink -f "$(command -v flutter)")")")"
          '';
        };
      });
    };
}
