//go:build windows

package main

import (
	"errors"
	"fmt"
	"time"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc"
)

// windowsServiceController drives the RustDeskRelayAgent Windows
// service for the manual update entry: the operator runs
// `relay-agent.exe update` from a console (administrator), the
// service is stopped, binaries are replaced (renaming the running
// update process's own exe aside is allowed on Windows), and the
// service is started again. Without the service installed it
// reports installed=false and the update falls back to
// replace-in-place plus a manual-restart prompt; a foreground agent
// still running would keep hbbr.exe locked and the replacement
// would fail cleanly with the old binaries restored.
type windowsServiceController struct{}

func newServiceController() serviceController { return windowsServiceController{} }

// prepareConsole switches the console to UTF-8, like the service
// subcommands, so Chinese output is not mojibake on a GBK console.
func prepareConsole() {
	_ = windows.SetConsoleCP(65001)
	_ = windows.SetConsoleOutputCP(65001)
}

func (windowsServiceController) state() (bool, bool, error) {
	m, err := connectMgr()
	if err != nil {
		return false, false, err
	}
	defer m.Disconnect()
	s, err := m.OpenService(svcName)
	if err != nil {
		if errors.Is(err, windows.ERROR_SERVICE_DOES_NOT_EXIST) {
			return false, false, nil
		}
		return false, false, fmt.Errorf("打开服务 %s 失败（请以管理员身份运行）：%v", svcName, err)
	}
	defer s.Close()
	st, err := s.Query()
	if err != nil {
		return true, false, fmt.Errorf("查询服务状态失败：%v", err)
	}
	running := st.State != svc.Stopped && st.State != svc.StopPending
	return true, running, nil
}

func (windowsServiceController) stop() error {
	s, err := openSvc()
	if err != nil {
		return err
	}
	defer s.Close()
	st, err := s.Query()
	if err == nil && st.State == svc.Stopped {
		return nil
	}
	if _, err := s.Control(svc.Stop); err != nil {
		return fmt.Errorf("停止服务失败（请以管理员身份运行）：%v", err)
	}
	return waitState(s, svc.Stopped, 30*time.Second)
}

func (windowsServiceController) start() error {
	s, err := openSvc()
	if err != nil {
		return err
	}
	defer s.Close()
	st, err := s.Query()
	if err == nil && st.State == svc.Running {
		return nil
	}
	if err := s.Start(); err != nil {
		return fmt.Errorf("启动服务失败：%v", err)
	}
	return waitState(s, svc.Running, 30*time.Second)
}

func (windowsServiceController) startHint() string {
	return "relay-agent.exe start"
}

func (windowsServiceController) manualRestartHint() string {
	return "本机没有安装 Windows 服务 " + svcName + "，请手动重启前台运行的 relay-agent 使新版生效。"
}
