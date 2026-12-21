{
  description = "incus-ui: hub, per-host agent and Flutter app for several Incus hosts";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      # Dev machines. Each can build both targets, the foreign one by true
      # cross-compilation (no emulation needed).
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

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
          version = "0.1.0";
          inherit src;
          # The workspace is in `backend/`; the source also holds the committed
          # OpenAPI file, which a test compares with the generated one.
          buildAndTestSubdir = "backend";
          cargoRoot = "backend";
          cargoLock.lockFile = ./backend/Cargo.lock;
          cargoBuildFlags = [ "-p" crate ];
          cargoTestFlags = [ "-p" crate ];
          inherit doCheck;
          # nixpkgs' cargo hook points libsqlite3-sys at the system sqlite. We use
          # the bundled copy instead (one static binary, no host/target sqlite
          # mismatch when cross-compiling).
          preBuild = "export LIBSQLITE3_SYS_USE_PKG_CONFIG=0 AWS_LC_SYS_USE_SYSTEM=0";
          meta.mainProgram = bin;
        };

      hub = { crate = "server"; bin = "incus-ui"; };
      agent = { crate = "agent"; bin = "incus-ui-agent"; };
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
          # Cross builds: tests are not run, the result may not execute here.
          hub-aarch64 = mkPackage arm (hub // { doCheck = false; });
          agent-aarch64 = mkPackage arm (agent // { doCheck = false; });
          hub-x86_64 = mkPackage x86 (hub // { doCheck = false; });
          agent-x86_64 = mkPackage x86 (agent // { doCheck = false; });
        });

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
          ];
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          # Lets plain `dart run` (e.g. `dart run swagger_parser`) resolve the
          # Flutter SDK packages of a Flutter project.
          shellHook = ''
            export FLUTTER_ROOT="$(dirname "$(dirname "$(readlink -f "$(command -v flutter)")")")"
          '';
        };
      });
    };
}
