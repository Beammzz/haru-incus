# services.incus-ui-agent: the per-host agent (`incus-ui-agent run`) as root,
# next to Incus. It starts only once enrolled:
#   incus-ui-agent enroll - --state-dir /var/lib/incus-ui-agent   (token on stdin)
#   systemctl start incus-ui-agent
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.incus-ui-agent;
  stateDir = "/var/lib/incus-ui-agent";
in
{
  options.services.incus-ui-agent = {
    enable = lib.mkEnableOption "the incus-ui agent";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.agent;
      defaultText = lib.literalExpression "incus-ui.packages.\${system}.agent";
      description = "The agent package (binary `incus-ui-agent`).";
    };

    shellUser = lib.mkOption {
      # The agent's own rule: `login` must not take it for an option.
      type = lib.types.strMatching "[a-z_][a-z0-9_-]*";
      default = "root";
      description = "User whose login shell the host shell runs.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = config.virtualisation.incus.enable;
        message = "services.incus-ui-agent needs virtualisation.incus.enable";
      }
    ];

    # For `incus-ui-agent enroll`.
    environment.systemPackages = [ cfg.package ];

    systemd.services.incus-ui-agent = {
      description = "incus-ui agent";
      wantedBy = [ "multi-user.target" ];
      requires = [ "incus.service" ];
      wants = [ "network-online.target" ];
      after = [
        "incus.service"
        "network-online.target"
      ];
      # Not enrolled yet: skip rather than start.
      unitConfig.ConditionPathExists = "${stateDir}/hub.toml";
      serviceConfig = {
        ExecStart = lib.escapeShellArgs [
          (lib.getExe cfg.package)
          "run"
          "--state-dir"
          stateDir
          "--shell-user"
          cfg.shellUser
          "--login-program"
          # Not on the unit's PATH.
          config.services.getty.loginProgram
        ];
        StateDirectory = "incus-ui-agent";
        StateDirectoryMode = "0700";
        Restart = "always";
        RestartSec = 5;
      };
    };
  };
}
