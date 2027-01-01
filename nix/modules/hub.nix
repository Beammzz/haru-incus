# services.incus-ui-hub: the hub (`incus-ui serve`) as a hardened systemd
# service under the static user `incus-ui`. Make the user once with
#   sudo -u incus-ui incus-ui admin init --config /etc/incus-ui/config.toml
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.incus-ui-hub;
  system = pkgs.stdenv.hostPlatform.system;
  toml = pkgs.formats.toml { };
  configPath = "/etc/incus-ui/config.toml";
  # TOML has no null: an unset optional setting is left out.
  configFile = toml.generate "incus-ui.toml" (lib.filterAttrs (_: v: v != null) cfg.settings);
  port = addr: lib.toInt (lib.last (lib.splitString ":" addr));
in
{
  options.services.incus-ui-hub = {
    enable = lib.mkEnableOption "the HaruIncus hub";

    package = lib.mkOption {
      type = lib.types.package;
      # Downloaded on the branch `stable`, else built without the tests.
      default = self.packages.${system}.hub-release;
      defaultText = lib.literalExpression "incus-ui.packages.\${system}.hub-release";
      description = "The hub package (binary `incus-ui`).";
    };

    settings = lib.mkOption {
      description = ''
        The hub's config (`Config` in backend/crates/server/src/config.rs),
        written as TOML to ${configPath}. `bind`, `agent_urls` and
        `public_origin` have no default. `diag = true` serves the reverse proxy
        diagnostics (behind sign-in); off by default.
      '';
      example = lib.literalExpression ''
        {
          bind = "198.51.100.7:8484";
          agent_urls = [ "https://192.0.2.10:8485" "https://198.51.100.7:8485" ];
          public_origin = "https://incus.example.com";
          trusted_proxies = [ "198.51.100.1" ];
        }
      '';
      type = lib.types.submodule {
        freeformType = toml.type;
        options = {
          bind = lib.mkOption {
            type = lib.types.str;
            description = "Address of the web UI and API (`IP:port`).";
          };
          agent_bind = lib.mkOption {
            type = lib.types.str;
            default = "0.0.0.0:8485";
            description = "Address the agents connect to (mTLS only).";
          };
          data_dir = lib.mkOption {
            type = lib.types.str;
            default = "/var/lib/incus-ui";
            readOnly = true;
            description = "Database and hub cert; the service's StateDirectory.";
          };
          web_dir = lib.mkOption {
            type = lib.types.nullOr lib.types.path;
            default = self.packages.${system}.web-release;
            defaultText = lib.literalExpression "incus-ui.packages.\${system}.web-release";
            description = "The Flutter web build to serve at `/`; null serves no web app.";
          };
        };
      };
    };

    openFirewallOn = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "wt0" ];
      description = ''
        Interfaces on which the port of `bind` (web UI and API) is opened in
        the firewall. None by default.
      '';
    };

    openAgentFirewallOn = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [
        "wt0"
        "enp1s0"
      ];
      description = ''
        Interfaces on which the port of `agent_bind` (the agents' mTLS
        listener) is opened in the firewall. None by default. Open it on every
        interface an `agent_urls` entry is reached through: an agent uses the
        first of those URLs it can reach.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment.etc."incus-ui/config.toml".source = configFile;
    # For `incus-ui admin init`.
    environment.systemPackages = [ cfg.package ];

    users.users.incus-ui = {
      isSystemUser = true;
      group = "incus-ui";
      home = cfg.settings.data_dir;
    };
    users.groups.incus-ui = { };

    # Per-interface rules only (`iifname`); never a global port.
    networking.firewall.interfaces = lib.mkMerge [
      (lib.genAttrs cfg.openFirewallOn (_: {
        allowedTCPPorts = [ (port cfg.settings.bind) ];
      }))
      (lib.genAttrs cfg.openAgentFirewallOn (_: {
        allowedTCPPorts = [ (port cfg.settings.agent_bind) ];
      }))
    ];

    systemd.services.incus-ui = {
      description = "HaruIncus hub";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];
      restartTriggers = [ configFile ];
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} serve --config ${configPath}";
        User = "incus-ui";
        Group = "incus-ui";
        StateDirectory = "incus-ui";
        StateDirectoryMode = "0700";
        UMask = "0077";
        # Also when `bind` is on an interface (NetBird) that isn't up in the 2 min
        # the hub waits for it.
        Restart = "always";
        RestartSec = 5;

        NoNewPrivileges = true;
        CapabilityBoundingSet = "";
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RemoveIPC = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
          "~@resources"
        ];
      };
    };
  };
}
