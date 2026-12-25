package main

// relay-agent update — command-line self-update to the latest formal
// VantDesk release (minimal tier):
//
//  1. Query GitHub releases/latest for wirh/vantdesk (direct first,
//     then mirrors, then the /releases/latest redirect fallback —
//     the same order the server's one-click updater uses).
//  2. Compare with the build-injected agentVersion; already current
//     (or newer) stops there, never downgrades.
//  3. Download this platform's relay package
//     vantdesk-relay-{platform}-vX.Y.Z.zip. Download source semantics
//     match the server mirror switch: without --mirror only a direct
//     GitHub connection is tried; with --mirror the mirrors are used
//     directly (custom --mirror-prefix first, then the five built-in
//     mirrors), abandoning a source after 20 s without data or a
//     15 s window below ~50 KB/s and moving to the next mirror.
//  4. SHA-256 verification is fail-closed, as on the server: the
//     GitHub API asset digest and SHA256SUMS.txt cross-check each
//     other (both present must agree, one present is used, neither
//     cancels the update); each downloaded copy is verified and a
//     mismatch discards that source and tries the next.
//  5. Extract only hbbr and relay-agent (whitelist by file name,
//     written to fixed staging names — zip entry paths are never
//     used as filesystem paths, so traversal entries cannot escape),
//     verify the staged binaries run and the staged agent reports
//     the target version, then stop the service, back the current
//     binaries up to .bak, rename the staged ones into place and
//     restart. A failed health check (service not running, or the
//     hbbr loopback console not answering when it answered before)
//     restores the .bak binaries and restarts again.
//  6. agent.json, relay.env, id_ed25519(.pub) and logs/ are never
//     touched. An exclusive lock file keeps two updates from racing.
//
// Without a service to manage (no systemd unit on Linux, no Windows
// service) the binaries are still replaced in place — on Linux the
// running processes keep the old inode — and the operator is told to
// restart the foreground agent manually; there is no health check
// (hence no automatic rollback) on that path beyond the staged
// binary checks. The service-internal self-update helper, --check /
// --version / --preview / --rollback and server-pushed mirror state
// are deliberately left for a later tier.

import (
	"archive/zip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"time"
)

const (
	updateAPIURL       = "https://api.github.com/repos/wirh/vantdesk/releases/latest"
	updateDownloadBase = "https://github.com/wirh/vantdesk/releases/download/"
	updateLatestPage   = "https://github.com/wirh/vantdesk/releases/latest"

	updateLockName    = ".relay-agent-update.lock"
	updateStagingName = "update-staging"

	// Stall detection, mirroring the server downloader: abort a
	// source after 20 s without any data, or when the trailing
	// 15 s window averages below ~50 KB/s.
	stallNoDataTimeout = 20 * time.Second
	stallWindow        = 15 * time.Second
	stallMinRate       = 50 * 1024 // bytes per second
	downloadMaxTime    = 30 * time.Minute

	healthTimeout = 45 * time.Second
)

// ghMirrors are the built-in GitHub acceleration mirrors (prefix
// style: mirror + full URL), the same five the server uses.
var ghMirrors = []string{
	"https://gh-proxy.com/",
	"https://ghproxy.net/",
	"https://gh-proxy.ygxz.in/",
	"https://ghfast.top/",
	"https://ghps.cc/",
}

// ---------------------------------------------------------------------------
// Versions

// parseVersion parses "1.0.6", "v1.0.6" or "v1.0.6-preview" into a
// comparable tuple; the last element ranks a formal release above a
// preview of the same number, as the server does.
func parseVersion(s string) ([4]uint64, bool) {
	var out [4]uint64
	t := strings.TrimSpace(s)
	t = strings.TrimPrefix(t, "v")
	formal := uint64(1)
	if strings.HasSuffix(t, "-preview") {
		t = strings.TrimSuffix(t, "-preview")
		formal = 0
	}
	parts := strings.Split(t, ".")
	if len(parts) != 3 {
		return out, false
	}
	for i, p := range parts {
		if p == "" {
			return out, false
		}
		for _, c := range []byte(p) {
			if c < '0' || c > '9' {
				return out, false
			}
		}
		n, err := strconv.ParseUint(p, 10, 64)
		if err != nil {
			return out, false
		}
		out[i] = n
	}
	out[3] = formal
	return out, true
}

// compareVersions returns -1, 0 or 1. Unparsable input sorts below
// any parsable version, so a build with a garbled injected version
// can still update its way out.
func compareVersions(a, b string) int {
	va, oka := parseVersion(a)
	vb, okb := parseVersion(b)
	if oka != okb {
		if oka {
			return 1
		}
		return -1
	}
	if !oka {
		return 0
	}
	for i := 0; i < 4; i++ {
		if va[i] != vb[i] {
			if va[i] < vb[i] {
				return -1
			}
			return 1
		}
	}
	return 0
}

// ---------------------------------------------------------------------------
// Platform

// relayPlatforms are the published relay package platforms.
var relayPlatforms = map[string]bool{
	"linux-x86_64-glibc":  true,
	"linux-aarch64-glibc": true,
	"linux-aarch64-musl":  true,
	"windows-x86_64":      true,
}

// platformConsistent reports whether an injected buildPlatform can
// belong to this binary at all; a mismatch means the packaging mixed
// binaries up, and updating would download the wrong package.
func platformConsistent(platform, goos, goarch string) bool {
	switch platform {
	case "windows-x86_64":
		return goos == "windows" && goarch == "amd64"
	case "linux-x86_64-glibc":
		return goos == "linux" && goarch == "amd64"
	case "linux-aarch64-glibc", "linux-aarch64-musl":
		return goos == "linux" && goarch == "arm64"
	}
	return false
}

// detectAarch64Libc probes the system dynamic loaders: the agent is
// statically linked, so its own linkage says nothing. exists is
// injected for tests. Returns "musl", "glibc", or "" when neither
// loader is found.
func detectAarch64Libc(exists func(string) bool) string {
	for _, p := range []string{
		"/lib/ld-musl-aarch64.so.1",
		"/lib/libc.musl-aarch64.so.1",
		"/usr/lib/ld-musl-aarch64.so.1",
	} {
		if exists(p) {
			return "musl"
		}
	}
	for _, p := range []string{
		"/lib/ld-linux-aarch64.so.1",
		"/lib64/ld-linux-aarch64.so.1",
		"/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1",
	} {
		if exists(p) {
			return "glibc"
		}
	}
	return ""
}

// relayPlatform resolves this host's relay package platform: the
// build-injected value when present (validated against GOOS/GOARCH),
// otherwise GOOS/GOARCH plus loader probing for aarch64 libc. The
// second return value is a human note when a guess was made.
func relayPlatform() (string, string, error) {
	if buildPlatform != "" {
		if !relayPlatforms[buildPlatform] {
			return "", "", fmt.Errorf("构建注入的平台 %q 不是已发布的中继包平台，已取消更新", buildPlatform)
		}
		if !platformConsistent(buildPlatform, runtime.GOOS, runtime.GOARCH) {
			return "", "", fmt.Errorf("构建注入的平台 %s 与本机 %s/%s 不符（打包可能串包），已取消更新", buildPlatform, runtime.GOOS, runtime.GOARCH)
		}
		return buildPlatform, "", nil
	}
	switch {
	case runtime.GOOS == "windows" && runtime.GOARCH == "amd64":
		return "windows-x86_64", "", nil
	case runtime.GOOS == "linux" && runtime.GOARCH == "amd64":
		// No linux-x86_64-musl relay package is published.
		return "linux-x86_64-glibc", "", nil
	case runtime.GOOS == "linux" && runtime.GOARCH == "arm64":
		libc := detectAarch64Libc(func(p string) bool {
			_, err := os.Stat(p)
			return err == nil
		})
		if libc == "" {
			return "linux-aarch64-glibc", "未探测到 musl/glibc 加载器，按 glibc 包更新；若本机是 OpenWrt/Alpine 等 musl 系统请勿继续，改手动下载 linux-aarch64-musl 包", nil
		}
		return "linux-aarch64-" + libc, "", nil
	}
	return "", "", fmt.Errorf("当前平台 %s/%s 没有中继发布包，不支持命令行更新", runtime.GOOS, runtime.GOARCH)
}

func agentBinaryName() string {
	if runtime.GOOS == "windows" {
		return "relay-agent.exe"
	}
	return "relay-agent"
}

// updateBinaryNames are the only files an update replaces, in
// replacement order.
func updateBinaryNames() []string {
	return []string{hbbrBinaryName(), agentBinaryName()}
}

// ---------------------------------------------------------------------------
// Download sources

type updateOptions struct {
	mirror       bool
	mirrorPrefix string // normalized, ends with "/"; "" when unset
}

// normalizeMirrorPrefix validates a user-supplied mirror prefix and
// returns it with exactly one trailing slash, ready to prepend to a
// full GitHub URL.
func normalizeMirrorPrefix(raw string) (string, error) {
	s := strings.TrimSpace(raw)
	if s == "" {
		return "", nil
	}
	u, err := url.Parse(s)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return "", fmt.Errorf("镜像前缀无效：%q（应形如 https://gh-proxy.com）", raw)
	}
	if u.RawQuery != "" || u.Fragment != "" {
		return "", fmt.Errorf("镜像前缀无效：%q（不应带查询串或锚点）", raw)
	}
	return strings.TrimRight(s, "/") + "/", nil
}

// mirrorPrefixes returns the mirror try order: the custom prefix
// first (explicit configuration), then the built-in mirrors,
// de-duplicated.
func mirrorPrefixes(custom string) []string {
	var out []string
	seen := map[string]bool{}
	add := func(p string) {
		if p != "" && !seen[p] {
			seen[p] = true
			out = append(out, p)
		}
	}
	add(custom)
	for _, m := range ghMirrors {
		add(m)
	}
	return out
}

type downloadCandidate struct {
	label string
	url   string
}

func mirrorCandidate(prefix, direct string) downloadCandidate {
	label := "镜像 " + strings.TrimRight(prefix, "/")
	return downloadCandidate{label: label, url: prefix + direct}
}

// downloadCandidates is the package-download try order under the
// mirror-switch semantics: switch off means direct GitHub only;
// switch on means mirrors directly (custom first, then built-ins),
// with no direct attempt.
func downloadCandidates(direct string, opts updateOptions) []downloadCandidate {
	if !opts.mirror {
		return []downloadCandidate{{label: "直连 GitHub", url: direct}}
	}
	var out []downloadCandidate
	for _, p := range mirrorPrefixes(opts.mirrorPrefix) {
		c := mirrorCandidate(p, direct)
		if p == opts.mirrorPrefix && opts.mirrorPrefix != "" {
			c.label = "自定义镜像 " + strings.TrimRight(p, "/")
		}
		out = append(out, c)
	}
	return out
}

// apiCandidates is the version-check try order, independent of the
// mirror switch (as on the server): direct GitHub API first, then
// each mirror.
func apiCandidates(direct string, opts updateOptions) []downloadCandidate {
	out := []downloadCandidate{{label: "直连 GitHub", url: direct}}
	for _, p := range mirrorPrefixes(opts.mirrorPrefix) {
		c := mirrorCandidate(p, direct)
		if p == opts.mirrorPrefix && opts.mirrorPrefix != "" {
			c.label = "自定义镜像 " + strings.TrimRight(p, "/")
		}
		out = append(out, c)
	}
	return out
}

// ---------------------------------------------------------------------------
// Hash verification (fail-closed)

func validSHA256Hex(s string) bool {
	if len(s) != 64 {
		return false
	}
	for _, c := range []byte(s) {
		isDigit := c >= '0' && c <= '9'
		isHex := (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F')
		if !isDigit && !isHex {
			return false
		}
	}
	return true
}

// parseAssetDigest extracts the hex from a GitHub API asset digest
// ("sha256:<hex>"), or "" when absent/malformed.
func parseAssetDigest(digest string) string {
	hexPart, ok := strings.CutPrefix(strings.TrimSpace(digest), "sha256:")
	if !ok {
		return ""
	}
	hexPart = strings.ToLower(hexPart)
	if !validSHA256Hex(hexPart) {
		return ""
	}
	return hexPart
}

// parseSHA256Sums returns the expected hash for name from a
// SHA256SUMS.txt body ("<hex>  <name>" / "<hex> *<name>" lines), or
// "" when the file has no well-formed entry for it.
func parseSHA256Sums(text, name string) string {
	for _, line := range strings.Split(text, "\n") {
		fields := strings.Fields(line)
		if len(fields) < 2 {
			continue
		}
		if strings.TrimPrefix(fields[1], "*") == name {
			h := strings.ToLower(fields[0])
			if validSHA256Hex(h) {
				return h
			}
			return ""
		}
	}
	return ""
}

// resolveExpectedHash cross-checks the two hash sources. Both
// present must agree; one present is used; neither cancels the
// update rather than installing an unverified binary that will run
// with service privileges.
func resolveExpectedHash(apiDigest, sumsHash string) (string, error) {
	switch {
	case apiDigest != "" && sumsHash != "" && apiDigest != sumsHash:
		return "", errors.New("更新包校验值不一致（发布信息与 SHA256SUMS 对不上），已取消更新")
	case apiDigest != "":
		return apiDigest, nil
	case sumsHash != "":
		return sumsHash, nil
	default:
		return "", errors.New("无法获取更新包的 SHA-256 校验值，已取消更新（不安装未经校验的更新包）；请稍后重试或手动下载升级")
	}
}

// ---------------------------------------------------------------------------
// HTTP plumbing

func updateHTTPClient(totalTimeout time.Duration) *http.Client {
	tr := &http.Transport{
		Proxy: http.ProxyFromEnvironment,
		DialContext: (&net.Dialer{
			Timeout: 10 * time.Second,
		}).DialContext,
		TLSHandshakeTimeout:   10 * time.Second,
		ResponseHeaderTimeout: stallNoDataTimeout,
	}
	c := &http.Client{Transport: tr}
	if totalTimeout > 0 {
		c.Timeout = totalTimeout
	}
	return c
}

func updateRequest(ctx context.Context, rawURL string) (*http.Request, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawURL, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", "relay-agent/"+agentVersion)
	return req, nil
}

// fetchSmall GETs a small document (release JSON, SHA256SUMS.txt)
// with a size cap.
func fetchSmall(rawURL string, limit int64) ([]byte, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	req, err := updateRequest(ctx, rawURL)
	if err != nil {
		return nil, err
	}
	resp, err := updateHTTPClient(20 * time.Second).Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("HTTP %s", resp.Status)
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > limit {
		return nil, fmt.Errorf("响应过大（超过 %d 字节）", limit)
	}
	return data, nil
}

// ---------------------------------------------------------------------------
// Release lookup

type releaseAsset struct {
	Name   string `json:"name"`
	URL    string `json:"browser_download_url"`
	Size   int64  `json:"size"`
	Digest string `json:"digest"`
}

type releaseInfo struct {
	Tag     string // e.g. v1.0.6
	Version string // e.g. 1.0.6
	Asset   releaseAsset
	SumsURL string
}

// parseReleaseJSON extracts the tag and this platform's asset from a
// releases/latest document. assetFound is false (with a valid tag)
// when the release carries no package for the platform.
func parseReleaseJSON(data []byte, platform string) (info releaseInfo, assetFound bool, err error) {
	var doc struct {
		TagName string         `json:"tag_name"`
		Assets  []releaseAsset `json:"assets"`
	}
	if err := json.Unmarshal(data, &doc); err != nil {
		return info, false, fmt.Errorf("解析发布信息失败：%v", err)
	}
	ver, ok := parseVersion(doc.TagName)
	if !ok || ver[3] != 1 {
		return info, false, fmt.Errorf("发布信息里的版本号 %q 不是正式版三段式版本", doc.TagName)
	}
	info.Tag = "v" + strings.TrimPrefix(strings.TrimSpace(doc.TagName), "v")
	info.Version = strings.TrimPrefix(info.Tag, "v")
	want := relayAssetName(platform, info.Tag)
	for _, a := range doc.Assets {
		switch a.Name {
		case want:
			info.Asset = a
			assetFound = true
		case "SHA256SUMS.txt":
			info.SumsURL = a.URL
		}
	}
	if assetFound {
		// Never follow an asset URL outside the project's own
		// release download path, whatever the metadata says.
		if !strings.HasPrefix(info.Asset.URL, updateDownloadBase) {
			return info, false, fmt.Errorf("发布信息里的下载地址异常：%s", info.Asset.URL)
		}
		if !strings.HasPrefix(info.SumsURL, updateDownloadBase) {
			info.SumsURL = updateDownloadBase + info.Tag + "/SHA256SUMS.txt"
		}
	}
	return info, assetFound, nil
}

func relayAssetName(platform, tag string) string {
	return "vantdesk-relay-" + platform + "-" + tag + ".zip"
}

// tagFromURL extracts a formal version tag from a release URL such
// as ".../releases/tag/v1.0.6".
func tagFromURL(raw string) string {
	u := strings.TrimRight(strings.TrimSpace(raw), "/")
	idx := strings.Index(u, "/tag/")
	if idx < 0 {
		return ""
	}
	seg := u[idx+len("/tag/"):]
	if i := strings.IndexAny(seg, "/?#"); i >= 0 {
		seg = seg[:i]
	}
	if ver, ok := parseVersion(seg); ok && ver[3] == 1 && strings.HasPrefix(seg, "v") {
		return seg
	}
	return ""
}

// tagFromHTML finds the first /releases/tag/vX.Y.Z reference in a
// release page body (a mirror that followed the redirect itself
// returns the page with 200 instead of the redirect).
func tagFromHTML(body string) string {
	const marker = "/releases/tag/"
	for {
		idx := strings.Index(body, marker)
		if idx < 0 {
			return ""
		}
		rest := body[idx+len(marker):]
		end := 0
		for end < len(rest) {
			c := rest[end]
			if (c >= '0' && c <= '9') || c == '.' || c == 'v' {
				end++
			} else {
				break
			}
		}
		if tag := tagFromURL("/tag/" + rest[:end]); tag != "" {
			return tag
		}
		body = rest
	}
}

// fetchRedirectTag reads the version from the /releases/latest
// redirect without following it (a second hop to github.com would
// bypass the mirror that just worked).
func fetchRedirectTag(rawURL string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	req, err := updateRequest(ctx, rawURL)
	if err != nil {
		return "", err
	}
	client := updateHTTPClient(15 * time.Second)
	client.CheckRedirect = func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}
	resp, err := client.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	switch {
	case resp.StatusCode >= 300 && resp.StatusCode < 400:
		if tag := tagFromURL(resp.Header.Get("Location")); tag != "" {
			return tag, nil
		}
		return "", errors.New("重定向地址里没有版本号")
	case resp.StatusCode == http.StatusOK:
		data, err := io.ReadAll(io.LimitReader(resp.Body, 2<<20))
		if err != nil {
			return "", err
		}
		if tag := tagFromHTML(string(data)); tag != "" {
			return tag, nil
		}
		return "", errors.New("响应页面里没有版本号")
	default:
		return "", fmt.Errorf("HTTP %s", resp.Status)
	}
}

// fetchLatestRelease resolves the latest formal release and this
// platform's asset: GitHub API direct first, then through each
// mirror, then the /releases/latest redirect through each mirror
// and direct (deterministic asset URL, no API digest — the sums
// file then carries the hash alone). Only when every path fails is
// the check a failure.
func fetchLatestRelease(platform string, opts updateOptions) (releaseInfo, error) {
	var lastErr error
	for _, c := range apiCandidates(updateAPIURL, opts) {
		data, err := fetchSmall(c.url, 4<<20)
		if err != nil {
			lastErr = fmt.Errorf("%s：%v", c.label, err)
			continue
		}
		info, found, err := parseReleaseJSON(data, platform)
		if err != nil {
			lastErr = fmt.Errorf("%s：%v", c.label, err)
			continue
		}
		if !found {
			return info, fmt.Errorf("%s 没有 %s 平台的中继包（%s），无法命令行更新", info.Tag, platform, relayAssetName(platform, info.Tag))
		}
		return info, nil
	}
	// Redirect fallback: mirrors first, then direct (server order).
	var pageURLs []downloadCandidate
	for _, p := range mirrorPrefixes(opts.mirrorPrefix) {
		pageURLs = append(pageURLs, mirrorCandidate(p, updateLatestPage))
	}
	pageURLs = append(pageURLs, downloadCandidate{label: "直连 GitHub", url: updateLatestPage})
	for _, c := range pageURLs {
		tag, err := fetchRedirectTag(c.url)
		if err != nil {
			lastErr = fmt.Errorf("%s：%v", c.label, err)
			continue
		}
		name := relayAssetName(platform, tag)
		return releaseInfo{
			Tag:     tag,
			Version: strings.TrimPrefix(tag, "v"),
			Asset: releaseAsset{
				Name: name,
				URL:  updateDownloadBase + tag + "/" + name,
			},
			SumsURL: updateDownloadBase + tag + "/SHA256SUMS.txt",
		}, nil
	}
	return releaseInfo{}, fmt.Errorf("检测更新失败：已尝试直连与 GitHub 加速镜像，均无法获取更新信息（最后错误：%v），请稍后重试", lastErr)
}

// fetchSumsHash downloads SHA256SUMS.txt through the download-source
// candidates and returns the entry for the asset, or "" when no
// source yields one. The first source that yields an entry wins; a
// disagreement with the API digest is resolved (fail-closed) by the
// caller, not by shopping for a friendlier sums file.
func fetchSumsHash(info releaseInfo, opts updateOptions) string {
	for _, c := range downloadCandidates(info.SumsURL, opts) {
		data, err := fetchSmall(c.url, 1<<20)
		if err != nil {
			continue
		}
		if h := parseSHA256Sums(string(data), info.Asset.Name); h != "" {
			return h
		}
	}
	return ""
}

// ---------------------------------------------------------------------------
// Package download with stall detection

type stallSample struct {
	at    time.Time
	total int64
}

// stallTracker decides the slow-source abort from (time, bytes)
// samples: once the trailing window spans stallWindow, an average
// rate below stallMinRate means the source is abandoned. Pure and
// clock-injected for tests; the no-data abort is the read timer in
// downloadToFile.
type stallTracker struct {
	samples []stallSample
}

func (t *stallTracker) add(at time.Time, total int64) (slow bool) {
	t.samples = append(t.samples, stallSample{at: at, total: total})
	// Keep the oldest sample that still brackets the window.
	for len(t.samples) > 2 && at.Sub(t.samples[1].at) >= stallWindow {
		t.samples = t.samples[1:]
	}
	front := t.samples[0]
	span := at.Sub(front.at)
	if span >= stallWindow && float64(total-front.total)/span.Seconds() < stallMinRate {
		return true
	}
	return false
}

type readChunk struct {
	data []byte
	err  error
}

// downloadToFile streams rawURL to dest, returning the SHA-256 and
// size of what landed. It aborts on stallNoDataTimeout without data,
// on the stallTracker slow verdict, or after downloadMaxTime, so
// the caller can move to the next source. progress (may be nil) is
// called with the running total at most every few seconds.
func downloadToFile(rawURL, dest string, progress func(total, contentLength int64)) (string, int64, error) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	req, err := updateRequest(ctx, rawURL)
	if err != nil {
		return "", 0, err
	}
	resp, err := updateHTTPClient(0).Do(req)
	if err != nil {
		return "", 0, fmt.Errorf("下载失败：%v", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return "", 0, fmt.Errorf("下载失败：HTTP %s", resp.Status)
	}
	file, err := os.Create(dest)
	if err != nil {
		return "", 0, fmt.Errorf("无法创建下载文件：%v", err)
	}
	defer file.Close()

	done := make(chan struct{})
	defer close(done)
	chunks := make(chan readChunk, 1)
	go func() {
		for {
			buf := make([]byte, 32*1024)
			n, rerr := resp.Body.Read(buf)
			select {
			case chunks <- readChunk{data: buf[:n], err: rerr}:
			case <-done:
				return
			}
			if rerr != nil {
				return
			}
		}
	}()

	hash := sha256.New()
	var total int64
	started := time.Now()
	lastProgress := started
	tracker := &stallTracker{}
	tracker.add(started, 0)
	noData := time.NewTimer(stallNoDataTimeout)
	defer noData.Stop()
	for {
		select {
		case <-noData.C:
			cancel()
			return "", total, fmt.Errorf("下载停滞（%d 秒没有收到数据），已中止", int(stallNoDataTimeout.Seconds()))
		case chunk := <-chunks:
			if len(chunk.data) > 0 {
				if _, err := file.Write(chunk.data); err != nil {
					return "", total, fmt.Errorf("写入下载文件失败：%v", err)
				}
				hash.Write(chunk.data)
				total += int64(len(chunk.data))
				now := time.Now()
				if now.Sub(started) > downloadMaxTime {
					cancel()
					return "", total, fmt.Errorf("下载超时（超过 %d 秒），已中止", int(downloadMaxTime.Seconds()))
				}
				if tracker.add(now, total) {
					cancel()
					return "", total, fmt.Errorf("下载过慢（持续 %d 秒低于约 %d KB/s），已中止", int(stallWindow.Seconds()), stallMinRate/1024)
				}
				if !noData.Stop() {
					select {
					case <-noData.C:
					default:
					}
				}
				noData.Reset(stallNoDataTimeout)
				if progress != nil && now.Sub(lastProgress) >= 5*time.Second {
					lastProgress = now
					progress(total, resp.ContentLength)
				}
			}
			if chunk.err != nil {
				if errors.Is(chunk.err, io.EOF) {
					if err := file.Sync(); err != nil {
						return "", total, fmt.Errorf("写入下载文件失败：%v", err)
					}
					return hex.EncodeToString(hash.Sum(nil)), total, nil
				}
				return "", total, fmt.Errorf("下载失败：%v", chunk.err)
			}
		}
	}
}

// ---------------------------------------------------------------------------
// Extraction (whitelist) and replacement

// maxBinarySize caps one extracted binary; the real ones are a few
// MB, this only stops a hostile or corrupt zip from filling the disk.
const maxBinarySize = 256 << 20

// extractRelayBinaries pulls exactly the whitelisted binaries out of
// the package zip into stagingDir under their fixed names. Entries
// are matched by base name only and entry paths are never used as
// filesystem paths, so "../" or absolute entries cannot write
// outside stagingDir; anything not whitelisted (install scripts,
// README, agent.json, keys, ...) is ignored, which is also what
// preserves the node's registration and configuration. Duplicate
// whitelist entries are refused as ambiguous.
func extractRelayBinaries(zipPath, stagingDir string, names []string) error {
	r, err := zip.OpenReader(zipPath)
	if err != nil {
		return fmt.Errorf("更新包不是有效的 ZIP 文件：%v", err)
	}
	defer r.Close()
	want := map[string]bool{}
	for _, n := range names {
		want[n] = true
	}
	found := map[string]bool{}
	for _, entry := range r.File {
		base := path.Base(entry.Name)
		if !want[base] || entry.FileInfo().IsDir() {
			continue
		}
		if found[base] {
			return fmt.Errorf("更新包里 %s 出现多次，已取消更新", base)
		}
		if entry.UncompressedSize64 > maxBinarySize {
			return fmt.Errorf("更新包里 %s 过大（%d 字节），已取消更新", base, entry.UncompressedSize64)
		}
		if err := extractZipEntry(entry, filepath.Join(stagingDir, base)); err != nil {
			return err
		}
		found[base] = true
	}
	for _, n := range names {
		if !found[n] {
			return fmt.Errorf("更新包里没有找到 %s，已取消更新", n)
		}
	}
	return nil
}

func extractZipEntry(entry *zip.File, dest string) error {
	rc, err := entry.Open()
	if err != nil {
		return fmt.Errorf("读取更新包失败：%v", err)
	}
	defer rc.Close()
	tmp := dest + ".tmp"
	out, err := os.OpenFile(tmp, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0o755)
	if err != nil {
		return fmt.Errorf("写入暂存文件失败：%v", err)
	}
	written, copyErr := io.Copy(out, io.LimitReader(rc, maxBinarySize+1))
	closeErr := out.Close()
	if copyErr != nil {
		os.Remove(tmp)
		return fmt.Errorf("解压 %s 失败：%v", path.Base(dest), copyErr)
	}
	if closeErr != nil {
		os.Remove(tmp)
		return fmt.Errorf("写入暂存文件失败：%v", closeErr)
	}
	if written > maxBinarySize {
		os.Remove(tmp)
		return fmt.Errorf("更新包里 %s 过大，已取消更新", path.Base(dest))
	}
	if written == 0 {
		os.Remove(tmp)
		return fmt.Errorf("更新包里 %s 是空文件，已取消更新", path.Base(dest))
	}
	// OpenFile's mode is masked by umask; the staged binaries must
	// be executable for the pre-flight version check.
	_ = os.Chmod(tmp, 0o755)
	if err := os.Rename(tmp, dest); err != nil {
		os.Remove(tmp)
		return fmt.Errorf("暂存 %s 失败：%v", path.Base(dest), err)
	}
	return nil
}

// replaceBinaries swaps the staged binaries into dir, keeping the
// previous ones as <name>.bak. The caller stops the service first
// (on Windows the running hbbr/agent images are locked against
// overwrite; renaming the running update process's own exe aside is
// allowed, which is what makes the manual Windows entry work). On
// any failure the already-swapped binaries are restored from .bak
// before returning the error.
func replaceBinaries(dir, stagingDir string, names []string) error {
	var swapped []string
	restore := func() {
		for _, n := range swapped {
			_ = os.Remove(filepath.Join(dir, n))
			_ = os.Rename(filepath.Join(dir, n+".bak"), filepath.Join(dir, n))
		}
	}
	for _, n := range names {
		current := filepath.Join(dir, n)
		backup := current + ".bak"
		_ = os.Remove(backup)
		if err := os.Rename(current, backup); err != nil {
			restore()
			return fmt.Errorf("备份 %s 失败：%v", n, err)
		}
		if err := os.Rename(filepath.Join(stagingDir, n), current); err != nil {
			_ = os.Rename(backup, current)
			restore()
			return fmt.Errorf("替换 %s 失败：%v", n, err)
		}
		_ = os.Chmod(current, 0o755)
		swapped = append(swapped, n)
	}
	return nil
}

// rollbackBinaries restores the .bak binaries over the current
// ones. The caller stops the service first.
func rollbackBinaries(dir string, names []string) error {
	for _, n := range names {
		current := filepath.Join(dir, n)
		backup := current + ".bak"
		if _, err := os.Stat(backup); err != nil {
			return fmt.Errorf("找不到备份 %s，无法自动回滚", n+".bak")
		}
		_ = os.Remove(current)
		if err := os.Rename(backup, current); err != nil {
			return fmt.Errorf("回滚 %s 失败：%v", n, err)
		}
		_ = os.Chmod(current, 0o755)
	}
	return nil
}

// checkStagedBinaries runs the staged binaries before anything is
// stopped or replaced: hbbr must execute, and the staged agent must
// report exactly the target version (catching a package built
// without version injection, which would otherwise re-update
// forever).
func checkStagedBinaries(stagingDir, targetVersion string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	hbbrOut, err := exec.CommandContext(ctx, filepath.Join(stagingDir, hbbrBinaryName()), "--version").Output()
	if err != nil || strings.TrimSpace(string(hbbrOut)) == "" {
		return fmt.Errorf("暂存的 hbbr 无法运行（%v），已取消更新", err)
	}
	agentOut, err := exec.CommandContext(ctx, filepath.Join(stagingDir, agentBinaryName()), "version").Output()
	if err != nil {
		return fmt.Errorf("暂存的 relay-agent 无法运行（%v），已取消更新", err)
	}
	reported := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(string(agentOut)), "relay-agent"))
	if compareVersions(reported, targetVersion) != 0 {
		return fmt.Errorf("暂存的 relay-agent 版本为 %q，与目标版本 %s 不符（打包未注入版本号？），已取消更新", reported, targetVersion)
	}
	return nil
}

// ---------------------------------------------------------------------------
// Update lock

// acquireUpdateLock takes the exclusive update lock in dir. The lock
// is a plain O_EXCL file: it is removed when the update finishes,
// and a leftover from a killed update is reported with the remedy
// instead of being silently stolen (a long download must not look
// like a stale lock).
func acquireUpdateLock(dir string) (release func(), err error) {
	lockPath := filepath.Join(dir, updateLockName)
	f, err := os.OpenFile(lockPath, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o644)
	if err != nil {
		if os.IsExist(err) {
			return nil, fmt.Errorf("另一个更新正在进行（锁文件 %s）；若确认没有更新在跑，删除该文件后重试", updateLockName)
		}
		return nil, fmt.Errorf("无法创建更新锁（目录不可写？Linux 下请用 sudo 运行）：%v", err)
	}
	fmt.Fprintf(f, "pid=%d started=%s\n", os.Getpid(), time.Now().Format(time.RFC3339))
	f.Close()
	return func() { _ = os.Remove(lockPath) }, nil
}

// ---------------------------------------------------------------------------
// Service control + health check

// serviceController abstracts the platform service manager. The
// implementations live in update_unix.go (systemd) and
// update_windows.go (Windows service). installed=false means there
// is no service to stop/start (foreground agent): the caller
// replaces in place and asks for a manual restart.
type serviceController interface {
	// state reports whether the service exists and is running.
	state() (installed, running bool, err error)
	stop() error
	start() error
	// startHint is the manual start command for the operator.
	startHint() string
	// manualRestartHint explains the no-service path.
	manualRestartHint() string
}

// waitHealthy polls until the service is running and, when
// requireConsole is set, the hbbr loopback console answers on the
// relay port. requireConsole is only set when the console answered
// before the update, so a node whose hbbr was already unreachable
// does not roll back a good update.
func waitHealthy(dir string, ctrl serviceController, requireConsole bool, timeout time.Duration) error {
	env, _ := loadRelayEnv(dir)
	port := env.EffectivePort()
	deadline := time.Now().Add(timeout)
	var lastErr error
	for {
		installed, running, err := ctrl.state()
		switch {
		case err != nil:
			lastErr = err
		case !installed:
			return errors.New("服务不存在")
		case !running:
			lastErr = errors.New("服务未在运行")
		case requireConsole:
			if _, _, err := querySessions(port); err != nil {
				lastErr = fmt.Errorf("hbbr 控制台（端口 %d）无响应：%v", port, err)
			} else {
				return nil
			}
		default:
			return nil
		}
		if time.Now().After(deadline) {
			return fmt.Errorf("健康检查超时（%d 秒）：%v", int(timeout.Seconds()), lastErr)
		}
		time.Sleep(time.Second)
	}
}

// ---------------------------------------------------------------------------
// The update command

func doUpdate(dir string, args []string) int {
	prepareConsole()
	fs := flag.NewFlagSet("update", flag.ContinueOnError)
	mirror := fs.Bool("mirror", false, "经 GitHub 加速镜像下载（不开则只直连 GitHub）")
	mirrorPrefix := fs.String("mirror-prefix", "", "自定义镜像前缀，如 https://gh-proxy.com（指定即按镜像下载）")
	fs.Usage = func() {
		fmt.Println("用法：")
		fmt.Println("  relay-agent update [--mirror] [--mirror-prefix <前缀>]")
		fmt.Println()
		fmt.Println("查最新正式版并更新本机中继：下载本平台中继包、SHA-256 校验、")
		fmt.Println("停服替换 hbbr 与 relay-agent、重启并健康检查，失败自动回滚。")
		fmt.Println("不带 --mirror 只直连 GitHub；带 --mirror 直接走镜像（自定义前缀")
		fmt.Println("优先，其次内置镜像），慢源自动切下一个镜像。agent.json、relay.env、")
		fmt.Println("密钥与 logs 不受影响。Linux 需能 systemctl restart 服务（通常 sudo），")
		fmt.Println("Windows 需管理员。")
	}
	if err := fs.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return 1
	}
	if fs.NArg() > 0 {
		fmt.Printf("未知参数：%s\n", strings.Join(fs.Args(), " "))
		fs.Usage()
		return 1
	}
	prefix, err := normalizeMirrorPrefix(*mirrorPrefix)
	if err != nil {
		fmt.Println("错误：", err)
		return 1
	}
	opts := updateOptions{mirror: *mirror || prefix != "", mirrorPrefix: prefix}
	if err := runUpdate(dir, opts); err != nil {
		fmt.Println("错误：", err)
		return 1
	}
	return 0
}

func runUpdate(dir string, opts updateOptions) error {
	release, err := acquireUpdateLock(dir)
	if err != nil {
		return err
	}
	defer release()

	platform, note, err := relayPlatform()
	if err != nil {
		return err
	}
	if note != "" {
		fmt.Println("注意：", note)
	}
	names := updateBinaryNames()
	for _, n := range names {
		if _, err := os.Stat(filepath.Join(dir, n)); err != nil {
			return fmt.Errorf("当前目录缺少 %s，请在中继包目录里运行 relay-agent update", n)
		}
	}

	fmt.Printf("当前版本 v%s，平台 %s，正在查最新正式版…\n", agentVersion, platform)
	info, err := fetchLatestRelease(platform, opts)
	if err != nil {
		return err
	}
	switch cmp := compareVersions(info.Version, agentVersion); {
	case cmp == 0:
		fmt.Printf("已是最新正式版 %s，无需更新。\n", info.Tag)
		return nil
	case cmp < 0:
		fmt.Printf("当前版本 v%s 高于最新正式版 %s，不降级。\n", agentVersion, info.Tag)
		return nil
	}
	fmt.Printf("发现新版本 %s，准备下载 %s…\n", info.Tag, info.Asset.Name)

	// Fail-closed hash resolution before any download: API digest
	// and SHA256SUMS.txt cross-check, neither available cancels.
	expectedHash, err := resolveExpectedHash(
		parseAssetDigest(info.Asset.Digest),
		fetchSumsHash(info, opts),
	)
	if err != nil {
		return err
	}

	stagingDir := filepath.Join(dir, updateStagingName)
	_ = os.RemoveAll(stagingDir)
	if err := os.MkdirAll(stagingDir, 0o755); err != nil {
		return fmt.Errorf("无法创建暂存目录（目录不可写？Linux 下请用 sudo 运行）：%v", err)
	}
	// Staging is scratch space; the .bak backups are the recovery
	// path once replacement starts. Keep staging only when a
	// rollback also failed, for manual recovery.
	keepStaging := false
	defer func() {
		if !keepStaging {
			_ = os.RemoveAll(stagingDir)
		}
	}()

	zipPart := filepath.Join(stagingDir, "update.zip.part")
	var lastErr error
	downloaded := false
	for _, c := range downloadCandidates(info.Asset.URL, opts) {
		fmt.Printf("下载来源：%s\n", c.label)
		_ = os.Remove(zipPart)
		hash, size, err := downloadToFile(c.url, zipPart, func(total, contentLength int64) {
			if contentLength > 0 {
				fmt.Printf("  已下载 %.1f / %.1f MB\n", float64(total)/(1<<20), float64(contentLength)/(1<<20))
			} else {
				fmt.Printf("  已下载 %.1f MB\n", float64(total)/(1<<20))
			}
		})
		if err != nil {
			lastErr = fmt.Errorf("%s：%v", c.label, err)
			fmt.Println(" ", lastErr)
			continue
		}
		if info.Asset.Size > 0 && size != info.Asset.Size {
			lastErr = fmt.Errorf("%s 返回的文件大小不符（%d != %d 字节），已丢弃", c.label, size, info.Asset.Size)
			fmt.Println(" ", lastErr)
			continue
		}
		if hash != expectedHash {
			lastErr = fmt.Errorf("%s 返回的更新包 SHA-256 校验不通过，已丢弃", c.label)
			fmt.Println(" ", lastErr)
			continue
		}
		downloaded = true
		break
	}
	if !downloaded {
		return fmt.Errorf("%s 的更新包下载失败，所有下载源都失败了。最后错误：%v", info.Tag, lastErr)
	}
	fmt.Println("下载完成，SHA-256 校验通过。")

	if err := extractRelayBinaries(zipPart, stagingDir, names); err != nil {
		return err
	}
	_ = os.Remove(zipPart)
	if err := checkStagedBinaries(stagingDir, info.Version); err != nil {
		return err
	}

	ctrl := newServiceController()
	installed, running, err := ctrl.state()
	if err != nil {
		return fmt.Errorf("查询服务状态失败：%v", err)
	}
	// Baseline for the health check: only require the hbbr console
	// afterwards if it answers now.
	consoleBaseline := false
	if installed && running {
		env, _ := loadRelayEnv(dir)
		if _, _, err := querySessions(env.EffectivePort()); err == nil {
			consoleBaseline = true
		}
		fmt.Println("正在停止服务…")
		if err := ctrl.stop(); err != nil {
			return fmt.Errorf("停止服务失败，未做任何替换：%v", err)
		}
	}

	fmt.Println("正在替换 hbbr 与 relay-agent（旧版备份为 .bak）…")
	if err := replaceBinaries(dir, stagingDir, names); err != nil {
		if installed && running {
			_ = ctrl.start()
		}
		return err
	}

	if !installed {
		fmt.Printf("已更新到 %s。%s\n", info.Tag, ctrl.manualRestartHint())
		return nil
	}
	if !running {
		fmt.Printf("已更新到 %s。服务此前未运行，未自动启动；启动：%s\n", info.Tag, ctrl.startHint())
		return nil
	}

	fmt.Println("正在启动服务并做健康检查…")
	startErr := ctrl.start()
	healthErr := waitHealthy(dir, ctrl, consoleBaseline, healthTimeout)
	if startErr == nil && healthErr == nil {
		fmt.Printf("更新完成：已升级到 %s，服务运行正常。旧版二进制保留为 .bak。\n", info.Tag)
		return nil
	}
	if startErr != nil {
		fmt.Println("启动服务失败：", startErr)
	}
	fmt.Println("健康检查失败，正在回滚到旧版…", healthErr)
	_ = ctrl.stop()
	if err := rollbackBinaries(dir, names); err != nil {
		keepStaging = true
		return fmt.Errorf("回滚失败：%v。暂存的新版二进制保留在 %s，旧版备份为 .bak，请手动恢复后启动服务（%s）", err, updateStagingName, ctrl.startHint())
	}
	if err := ctrl.start(); err != nil {
		return fmt.Errorf("已回滚到旧版二进制，但启动服务失败：%v。请手动启动：%s", err, ctrl.startHint())
	}
	if err := waitHealthy(dir, ctrl, consoleBaseline, healthTimeout); err != nil {
		return fmt.Errorf("已回滚到旧版并启动，但健康检查仍失败：%v。请查看 logs/ 与服务日志", err)
	}
	return fmt.Errorf("更新到 %s 后健康检查失败，已自动回滚到 v%s 并恢复运行", info.Tag, agentVersion)
}
