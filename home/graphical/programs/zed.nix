{
  config,
  lib,
  pkgs,
  ...
}:
let
  settings = {
    buffer_font_family = config.theme.fonts.monospace.name;
    buffer_font_size = 16;
    ui_font_family = config.theme.fonts.sansSerif.name;
    ui_font_size = 16;
    theme = pkgs.tinted-zed.themeName config.theme.colors;

    auto_install_extensions = {
      "csv" = true;
      "harper" = true;
      "html" = true;
      "ini" = true;
      "julia" = true;
      "latex" = true;
      "log" = true;
      "lua" = true;
      "make" = true;
      "nix" = true;
      "python" = true;
      "rust" = true;
      "toml" = true;
      "typst" = true;
      "xml" = true;
    };

    # claude is used externally
    disable_ai = true;
    auto_signature_help = true;
    auto_update = false;
    autosave = "on_focus_change";
    base_keymap = "VSCode";
    cli_default_open_behavior = "new_window";
    code_lens = "on";
    collaboration_panel = {
      button = false;
      dock = "right";
    };
    colorize_brackets = true;
    completion_menu_item_kind = "symbol";
    debugger.button = false;
    diagnostics.inline.enabled = true;
    document_folding_ranges = "off";
    format_on_save = "on";
    git_panel.dock = "left";
    indent_guides = {
      active_line_width = 1;
      background_coloring = "disabled";
      coloring = "fixed";
      line_width = 1;
    };
    inlay_hints.enabled = true;
    journal.hour_format = "hour24";

    jupyter = {
      enabled = true;
      # fallback kernels (overwritten by project local environments)
      kernel_selections = {
        julia = "julia-nixpkgs";
        python = "python3-nixpkgs";
      };
    };

    language_servers = [
      "!harper-ls"
      "..."
    ];

    languages =
      lib.genAttrs [ "Git Commit" "LaTeX" "Markdown" "Plain Text" "Typst" ] (_: {
        language_servers = [
          "harper-ls"
          "..."
        ];
      })
      // {
        Lua = {
          formatter = {
            external = {
              command = lib.getExe pkgs.stylua;
              arguments = [
                "--search-parent-directories"
                "--stdin-filepath"
                "{buffer_path}"
                "-"
              ];
            };
          };
        };
        Nix = {
          formatter.external = {
            command = lib.getExe pkgs.nixfmt;
          };
          language_servers = [
            "!nil"
            "!harper-ls"
            "nixd"
            "..."
          ];
          tab_size = 2;
        };
        Python = {
          code_actions_on_format = {
            "source.organizeImports.ruff" = true;
          };
          formatter = {
            language_server.name = "ruff";
          };
          language_servers = [
            "ruff"
            "ty"
            "!harper-ls"
            "!basedpyright"
            "!pylsp"
            "!pyright"
            "..."
          ];
        };
      };

    load_direnv = "shell_hook";
    lsp = (import ../../common/programs/lsp.nix { inherit config lib pkgs; }).zed;
    node = {
      path = lib.getExe pkgs.nodejs;
      npm_path = lib.getExe' pkgs.nodejs "npm";
    };
    outline_panel.dock = "left";
    project_panel = {
      dock = "left";
      git_status_indicator = false;
      hide_gitignore = false;
    };
    repl = {
      max_columns = 128;
      max_lines = 64;
    };
    restore_on_startup = "launchpad";
    semantic_tokens = "combined";
    show_signature_help_after_edits = true;
    show_whitespaces = "selection";
    soft_wrap = "bounded";
    status_bar = {
      line_endings_button = false;
      show_active_file = true;
    };
    sticky_scroll.enabled = true;
    tabs = {
      file_icons = true;
      git_status = true;
    };
    telemetry = {
      diagnostics = false;
      metrics = false;
    };
    terminal = {
      copy_on_select = true;
      dock = "bottom";
      shell.program = lib.getExe pkgs.fish;
      show_count_badge = false;
    };
    title_bar = {
      show_branch_status_icon = false;
      show_menus = false;
      show_sign_in = false;
      show_user_menu = false;
      show_user_picture = false;
    };
    toolbar.code_actions = true;
    unnecessary_code_fade = 0.4;
    vim.use_smartcase_find = true;
    vim_mode = true;
    which_key.enabled = true;
  };

  # LOCAL_NOTEBOOK_DEV enables the experimental .ipynb editor
  zed-editor = pkgs.symlinkJoin {
    inherit (pkgs.zed-editor) name meta;
    paths = [ pkgs.zed-editor ];
    nativeBuildInputs = [ pkgs.makeWrapper ];
    postBuild = ''
      wrapProgram $out/bin/zeditor --set LOCAL_NOTEBOOK_DEV 1
    '';
  };

  zed-wait = pkgs.writeShellScriptBin "zed-wait" ''
    exec ${lib.getExe' zed-editor "zeditor"} --wait "$@"
  '';
in
{
  packages = [
    zed-editor
    pkgs.texlive.bin.latexindent
  ];

  xdg.config.files."zed/themes/tinted.json".source = pkgs.tinted-zed.themeFor config.theme.colors;

  xdg.config.files."zed/settings.json" = {
    type = "copy";
    clobber = true;
    generator = (pkgs.formats.json { }).generate "zed-settings.json";
    value = settings;
  };

  environment.sessionVariables = {
    EDITOR = lib.getExe zed-wait;
    VISUAL = lib.getExe zed-wait;
  };
}
