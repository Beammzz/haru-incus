# services.incus-ui-agent: the per-host agent (`incus-ui-agent run`) as root,
# next to Incus. It starts only once enrolled:
#   incus-ui-agent enroll - --state-dir /var/lib/incus-ui-agent   (token on stdin)
#   systemctl start incus-ui-agent
self:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:
let
  cfg = config.services.incus-ui-agent;
  update = cfg.update;
  stateDir = "/var/lib/incus-ui-agent";
  # The agent's own rule for these names. Checked here too, as an agent that
  # refuses its arguments goes offline.
  nixName = lib.types.strMatching "[A-Za-z0-9._-]{1,128}";
in
{
  options.services.incus-ui-agent = {
    enable = lib.mkEnableOption "the HaruIncus agent";

    package = lib.mkOption {
      type = lib.types.package;
      # Downloaded on the branch `stable`, else built without the tests.
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.agent-release;
      defaultText = lib.literalExpression "incus-ui.packages.\${system}.agent-release";
      description = "The agent package (binary `incus-ui-agent`).";
    };

    shellUser = lib.mkOption {
      # The agent's own rule: `login` must not take it for an option.
      type = lib.types.strMatching "[a-z_][a-z0-9_-]*";
      default = "root";
      description = "User whose login shell the host shell runs.";
    };

    firewall = {
      enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Automatically open firewall ports for running instances' non-loopback
          Incus proxy devices, like Docker's published ports. Auto-detects
          `nftables` (`inet nixos-fw`) or `iptables`/`ip6tables` at runtime.
        '';
      };
    };

    update = {
      enable = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Whether the hub may update this host: build and switch to the NixOS
          configuration in `flake`, roll back to an earlier generation, and
          reboot. When off, the agent refuses all three.
        '';
      };

      flake = lib.mkOption {
        type = lib.types.str;
        default = "/etc/nixos";
        description = ''
          Directory on this host with the `flake.nix` and `flake.lock` of its
          NixOS configuration. An update writes the new `flake.lock` there once
          the build has succeeded.
        '';
      };

      target = lib.mkOption {
        type = nixName;
        default = config.networking.hostName;
        defaultText = lib.literalExpression "config.networking.hostName";
        description = "Which `nixosConfigurations.<target>` of `flake` to build.";
      };

      incusUiInput = lib.mkOption {
        type = nixName;
        default = "incus-ui";
        description = ''
          Name of the HaruIncus input in `flake.nix`: the one input that an
          update of only HaruIncus changes.
        '';
      };

      allowReboot = lib.mkOption {
        type = lib.types.bool;
        default = config.boot.kernel.enable;
        defaultText = lib.literalExpression "config.boot.kernel.enable";
        description = ''
          Whether the hub may reboot this host; needs `update.enable`. Turn it
          off where a new kernel takes more than a reboot, such as flashing a
          boot image by hand.
        '';
      };

      rebootNote = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "Flash the new boot image, then restart the phone.";
        description = ''
          What to do when a new kernel needs a reboot and `allowReboot` is off;
          shown in the app.
        '';
      };

      undoIfLost = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Go back to the system before when, after an update or a rollback from
          the app, the agent doesn't reach the hub within `undoAfterMinutes`.
          Such a host could only be mended from a shell of its own.
        '';
      };

      undoAfterMinutes = lib.mkOption {
        # The hub gives up on a host after 30.
        type = lib.types.ints.between 1 25;
        default = 10;
        description = "How long a new system has to reach the hub.";
      };

      cleanup = {
        automatic = lib.mkOption {
          type = lib.types.bool;
          # Not two schedules with a rule of their own each.
          default = !config.nix.gc.automatic;
          defaultText = lib.literalExpression "!config.nix.gc.automatic";
          description = ''
            Once a week, delete the NixOS generations that `keep` doesn't keep,
            and everything in the Nix store that nothing uses. Needs
            `update.enable`. The same can be done from the app at any time.
          '';
        };

        keep = lib.mkOption {
          type = lib.types.ints.between 1 1000;
          default = 5;
          description = ''
            How many of the newest generations a cleanup keeps. The current one
            and the booted one always stay.
          '';
        };
      };

      isHubHost = lib.mkOption {
        type = lib.types.bool;
        # A host with only the agent module doesn't have the hub's options.
        default = config.services.incus-ui-hub.enable or false;
        defaultText = lib.literalExpression "config.services.incus-ui-hub.enable or false";
        description = ''
          Whether the hub runs on this host. "Update all" uses it to choose when
          this host's turn comes. It applies even when `update.enable` is off.
        '';
      };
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

    # Incus looks for the names of PCI devices in /usr/share, which NixOS doesn't
    # have: without this the app can't say which graphics card is which.
    systemd.services.incus.environment.PCIDB_PATH = lib.mkDefault "${pkgs.hwdata}/share/hwdata/pci.ids";

    systemd.services.incus-ui-agent = {
      description = "HaruIncus agent";
      wantedBy = [ "multi-user.target" ];
      # Not `requires`: a host whose Incus doesn't start must still be there to
      # update, or to go back to the system before, from the app.
      wants = [
        "incus.service"
        "network-online.target"
      ];
      after = [
        "incus.service"
        "network-online.target"
      ];
      # Not enrolled yet: skip rather than start.
      unitConfig.ConditionPathExists = "${stateDir}/hub.toml";
      # `journalctl` for `host.logs`; the rest is what an update runs (the agent
      # hands its PATH on to the updater's unit).
      path = [
        config.systemd.package
      ]
      ++ lib.optionals cfg.firewall.enable [
        pkgs.nftables
        pkgs.iptables
      ]
      ++ lib.optionals update.enable [
        config.nix.package
        pkgs.git
        pkgs.coreutils
      ];
      serviceConfig = {
        # Not `escapeShellArgs`: systemd would expand `%` and `$` in the note.
        ExecStart = utils.escapeSystemdExecArgs (
          [
            (lib.getExe cfg.package)
            "run"
            "--state-dir"
            stateDir
            "--shell-user"
            cfg.shellUser
            "--login-program"
            # Not on the unit's PATH.
            config.services.getty.loginProgram
            "--sftp-server"
            "${config.services.openssh.package}/libexec/sftp-server"
          ]
          ++ lib.optional (!cfg.firewall.enable) "--disable-auto-firewall"
          ++ lib.optionals update.enable (
            [
              "--update-flake=${update.flake}"
              "--update-target=${update.target}"
              "--update-incus-ui-input=${update.incusUiInput}"
              "--cleanup-keep=${toString update.cleanup.keep}"
            ]
            ++ lib.optional update.cleanup.automatic "--cleanup-weekly"
            ++ lib.optional update.allowReboot "--allow-reboot"
            # An update looks for this name in the unit of the new system.
            ++ lib.optionals update.undoIfLost [
              "--link-file=/run/incus-ui-agent.linked"
              "--undo-after=${toString update.undoAfterMinutes}"
            ]
            ++ lib.optional (update.rebootNote != null) "--reboot-note=${update.rebootNote}"
          )
          ++ lib.optional update.isHubHost "--is-hub-host"
        );
        StateDirectory = "incus-ui-agent";
        StateDirectoryMode = "0700";
        Restart = "always";
        RestartSec = 5;
        # It ends by itself only when it isn't enrolled: nothing to try again.
        RestartPreventExitStatus = 0;
        # Also when its link to the hub hangs, rather than is down.
        WatchdogSec = 180;
        # A dump would have the key. Only the soft limit, as the host's shells
        # get it too.
        LimitCORE = "0:infinity";
        # Else a nix that is killed for want of memory (a check or a preview)
        # ends the agent, and with it the open shells.
        OOMPolicy = "continue";
      };
    };
  };
}
