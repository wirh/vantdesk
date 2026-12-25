//go:build !windows

package main

import (
	"context"
	"fmt"
	"os/exec"
	"strings"
	"time"
)

// systemdController drives the rustdesk-relay-agent systemd unit
// installed by install-relay.sh. Without systemctl or without the
// unit (foreground run, OpenWrt/procd, containers) it reports
// installed=false and the update falls back to replace-in-place
// plus a manual-restart prompt.
type systemdController struct{}

const systemdUnit = "rustdesk-relay-agent"

func newServiceController() serviceController { return systemdController{} }

// prepareConsole is a no-op on Unix; Windows switches the console
// to UTF-8 so the Chinese update output is not mojibake.
func prepareConsole() {}

func systemctl(args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	out, err := exec.CommandContext(ctx, "systemctl", args...).CombinedOutput()
	return strings.TrimSpace(string(out)), err
}

func (systemdController) state() (bool, bool, error) {
	if _, err := exec.LookPath("systemctl"); err != nil {
		return false, false, nil
	}
	if _, err := systemctl("cat", systemdUnit); err != nil {
		// No such unit (or systemd not running): no service to manage.
		return false, false, nil
	}
	out, _ := systemctl("is-active", systemdUnit)
	// "activating" counts as running: stopping it is still the
	// right move before replacing binaries.
	return true, out == "active" || out == "activating", nil
}

func (systemdController) stop() error {
	out, err := systemctl("stop", systemdUnit)
	if err != nil {
		return fmt.Errorf("systemctl stop %s 失败（权限不足时请用 sudo 运行 update）：%v %s", systemdUnit, err, out)
	}
	return nil
}

func (systemdController) start() error {
	out, err := systemctl("start", systemdUnit)
	if err != nil {
		return fmt.Errorf("systemctl start %s 失败（权限不足时请用 sudo 运行 update）：%v %s", systemdUnit, err, out)
	}
	return nil
}

func (systemdController) startHint() string {
	return "sudo systemctl start " + systemdUnit
}

func (systemdController) manualRestartHint() string {
	return "本机没有 systemd 服务 " + systemdUnit + "（或无 systemd），请手动重启前台运行的 relay-agent 使新版生效；重启前旧版仍在运行。"
}
