package main

import (
	"archive/zip"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestCompareVersions(t *testing.T) {
	cases := []struct {
		a, b string
		want int
	}{
		{"1.0.6", "1.0.6", 0},
		{"v1.0.6", "1.0.6", 0},
		{"1.0.6", "1.0.5", 1},
		{"1.0.5", "1.0.6", -1},
		{"1.1.0", "1.0.9", 1},
		{"2.0.0", "1.9.9", 1},
		{"1.0.10", "1.0.9", 1},
		// Formal ranks above preview of the same number.
		{"1.0.6", "1.0.6-preview", 1},
		{"1.0.6-preview", "1.0.6", -1},
		{"1.0.7-preview", "1.0.6", 1},
		// Unparsable sorts below parsable, equal to unparsable.
		{"garbage", "1.0.0", -1},
		{"1.0.0", "garbage", 1},
		{"", "also-bad", 0},
		{"1.0", "1.0.0", -1},
		{"1.0.0.1", "1.0.0", -1},
	}
	for _, c := range cases {
		if got := compareVersions(c.a, c.b); got != c.want {
			t.Errorf("compareVersions(%q, %q) = %d, want %d", c.a, c.b, got, c.want)
		}
	}
}

func TestDownloadCandidatesMirrorSwitch(t *testing.T) {
	direct := "https://github.com/wirh/vantdesk/releases/download/v1.0.6/pkg.zip"

	// Switch off: direct only.
	got := downloadCandidates(direct, updateOptions{})
	if len(got) != 1 || got[0].url != direct {
		t.Fatalf("mirror off candidates = %+v, want direct only", got)
	}

	// Switch on: mirrors directly, no direct attempt, built-in order.
	got = downloadCandidates(direct, updateOptions{mirror: true})
	if len(got) != len(ghMirrors) {
		t.Fatalf("mirror on candidates = %d, want %d", len(got), len(ghMirrors))
	}
	for i, c := range got {
		if c.url != ghMirrors[i]+direct {
			t.Errorf("candidate %d url = %q, want %q", i, c.url, ghMirrors[i]+direct)
		}
	}

	// Custom prefix goes first, then built-ins.
	custom := "https://mirror.example/"
	got = downloadCandidates(direct, updateOptions{mirror: true, mirrorPrefix: custom})
	if len(got) != len(ghMirrors)+1 || got[0].url != custom+direct {
		t.Fatalf("custom mirror candidates = %+v", got)
	}
	if !strings.Contains(got[0].label, "自定义镜像") {
		t.Errorf("custom candidate label = %q", got[0].label)
	}

	// A custom prefix equal to a built-in is de-duplicated.
	got = downloadCandidates(direct, updateOptions{mirror: true, mirrorPrefix: ghMirrors[0]})
	if len(got) != len(ghMirrors) {
		t.Fatalf("dedup candidates = %d, want %d", len(got), len(ghMirrors))
	}
}

func TestAPICandidatesDirectFirst(t *testing.T) {
	// The version check ignores the mirror switch: direct first,
	// then mirrors (custom first among them).
	for _, opts := range []updateOptions{
		{},
		{mirror: true},
		{mirrorPrefix: "https://mirror.example/"},
	} {
		got := apiCandidates(updateAPIURL, opts)
		if got[0].url != updateAPIURL {
			t.Errorf("opts %+v: first API candidate = %q, want direct", opts, got[0].url)
		}
		want := 1 + len(ghMirrors)
		if opts.mirrorPrefix != "" {
			want++
			if got[1].url != opts.mirrorPrefix+updateAPIURL {
				t.Errorf("opts %+v: second API candidate = %q, want custom mirror", opts, got[1].url)
			}
		}
		if len(got) != want {
			t.Errorf("opts %+v: %d API candidates, want %d", opts, len(got), want)
		}
	}
}

func TestNormalizeMirrorPrefix(t *testing.T) {
	good := map[string]string{
		"":                          "",
		"https://gh-proxy.com":      "https://gh-proxy.com/",
		"https://gh-proxy.com/":     "https://gh-proxy.com/",
		" https://m.example/prefix": "https://m.example/prefix/",
		"http://192.168.1.2:8080":   "http://192.168.1.2:8080/",
	}
	for in, want := range good {
		got, err := normalizeMirrorPrefix(in)
		if err != nil || got != want {
			t.Errorf("normalizeMirrorPrefix(%q) = %q, %v; want %q", in, got, err, want)
		}
	}
	for _, bad := range []string{"gh-proxy.com", "ftp://m.example", "https://", "https://m.example/?x=1"} {
		if _, err := normalizeMirrorPrefix(bad); err == nil {
			t.Errorf("normalizeMirrorPrefix(%q) accepted, want error", bad)
		}
	}
}

func TestResolveExpectedHash(t *testing.T) {
	a := strings.Repeat("a", 64)
	b := strings.Repeat("b", 64)
	if h, err := resolveExpectedHash(a, a); err != nil || h != a {
		t.Errorf("both agree = %q, %v", h, err)
	}
	if h, err := resolveExpectedHash(a, ""); err != nil || h != a {
		t.Errorf("api only = %q, %v", h, err)
	}
	if h, err := resolveExpectedHash("", b); err != nil || h != b {
		t.Errorf("sums only = %q, %v", h, err)
	}
	if _, err := resolveExpectedHash(a, b); err == nil {
		t.Error("disagreement accepted, want fail-closed error")
	}
	if _, err := resolveExpectedHash("", ""); err == nil {
		t.Error("neither source accepted, want fail-closed error")
	}
}

func TestParseHashSources(t *testing.T) {
	h := strings.Repeat("0123456789abcdef", 4)
	if got := parseAssetDigest("sha256:" + h); got != h {
		t.Errorf("parseAssetDigest = %q", got)
	}
	if got := parseAssetDigest("sha256:" + strings.ToUpper(h)); got != h {
		t.Errorf("parseAssetDigest upper = %q", got)
	}
	for _, bad := range []string{"", h, "sha256:xyz", "sha512:" + h} {
		if got := parseAssetDigest(bad); got != "" {
			t.Errorf("parseAssetDigest(%q) = %q, want empty", bad, got)
		}
	}

	sums := h + "  vantdesk-relay-linux-x86_64-glibc-v1.0.6.zip\n" +
		strings.Repeat("f", 64) + " *vantdesk-windows-x86_64-v1.0.6.zip\n"
	if got := parseSHA256Sums(sums, "vantdesk-relay-linux-x86_64-glibc-v1.0.6.zip"); got != h {
		t.Errorf("parseSHA256Sums = %q", got)
	}
	if got := parseSHA256Sums(sums, "vantdesk-windows-x86_64-v1.0.6.zip"); got != strings.Repeat("f", 64) {
		t.Errorf("parseSHA256Sums binary marker = %q", got)
	}
	if got := parseSHA256Sums(sums, "missing.zip"); got != "" {
		t.Errorf("parseSHA256Sums missing = %q, want empty", got)
	}
	if got := parseSHA256Sums("notahash  pkg.zip\n", "pkg.zip"); got != "" {
		t.Errorf("parseSHA256Sums malformed = %q, want empty", got)
	}
}

func TestStallTracker(t *testing.T) {
	base := time.Unix(1_700_000_000, 0)
	// Fast source: 1 MB/s never trips.
	fast := &stallTracker{}
	for i := 0; i <= 30; i++ {
		if fast.add(base.Add(time.Duration(i)*time.Second), int64(i)*(1<<20)) {
			t.Fatalf("fast source flagged slow at %ds", i)
		}
	}
	// Slow source: 10 KB/s trips once the window spans 15 s, not before.
	slow := &stallTracker{}
	for i := 0; i < 15; i++ {
		if slow.add(base.Add(time.Duration(i)*time.Second), int64(i)*10*1024) {
			t.Fatalf("slow source flagged before window filled at %ds", i)
		}
	}
	if !slow.add(base.Add(15*time.Second), 15*10*1024) {
		t.Fatal("10 KB/s over 15 s not flagged slow")
	}
	// Just above the threshold does not trip.
	edge := &stallTracker{}
	edge.add(base, 0)
	if edge.add(base.Add(15*time.Second), 15*stallMinRate) {
		t.Fatal("exactly-at-threshold rate flagged slow")
	}
	if !edge.add(base.Add(30*time.Second), 15*stallMinRate+14*stallMinRate) {
		t.Fatal("trailing window below threshold not flagged")
	}
	// A burst then silence-in-data terms: rate is judged on the
	// trailing window, so old burst bytes stop propping it up.
	burst := &stallTracker{}
	burst.add(base, 0)
	burst.add(base.Add(time.Second), 5<<20)
	if burst.add(base.Add(10*time.Second), 5<<20) {
		t.Fatal("burst still inside window flagged slow")
	}
	if !burst.add(base.Add(16*time.Second), 5<<20) {
		t.Fatal("stalled-after-burst not flagged once burst leaves window")
	}
}

// writeTestZip builds a zip with the given entry name -> content map.
func writeTestZip(t *testing.T, entries map[string]string, order []string) string {
	t.Helper()
	zipPath := filepath.Join(t.TempDir(), "pkg.zip")
	f, err := os.Create(zipPath)
	if err != nil {
		t.Fatal(err)
	}
	w := zip.NewWriter(f)
	for _, name := range order {
		entry, err := w.Create(name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := entry.Write([]byte(entries[name])); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	if err := f.Close(); err != nil {
		t.Fatal(err)
	}
	return zipPath
}

func TestExtractRelayBinariesWhitelist(t *testing.T) {
	entries := map[string]string{
		"vantdesk-relay-linux-x86_64-glibc/hbbr":        "new-hbbr",
		"vantdesk-relay-linux-x86_64-glibc/relay-agent": "new-agent",
		"vantdesk-relay-linux-x86_64-glibc/README.md":   "readme",
		"vantdesk-relay-linux-x86_64-glibc/agent.json":  "evil-credentials",
		"../agent.json":       "traversal",
		"../../id_ed25519":    "traversal-key",
		"/abs/path/relay.env": "traversal-env",
		"vantdesk-relay-linux-x86_64-glibc/logs/x.log": "log",
	}
	order := []string{
		"vantdesk-relay-linux-x86_64-glibc/hbbr",
		"vantdesk-relay-linux-x86_64-glibc/relay-agent",
		"vantdesk-relay-linux-x86_64-glibc/README.md",
		"vantdesk-relay-linux-x86_64-glibc/agent.json",
		"../agent.json",
		"../../id_ed25519",
		"/abs/path/relay.env",
		"vantdesk-relay-linux-x86_64-glibc/logs/x.log",
	}
	zipPath := writeTestZip(t, entries, order)
	staging := t.TempDir()
	if err := extractRelayBinaries(zipPath, staging, []string{"hbbr", "relay-agent"}); err != nil {
		t.Fatal(err)
	}
	// Exactly the two whitelisted binaries land in staging.
	got, err := os.ReadDir(staging)
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 {
		names := []string{}
		for _, e := range got {
			names = append(names, e.Name())
		}
		t.Fatalf("staging contains %v, want only hbbr and relay-agent", names)
	}
	for name, want := range map[string]string{"hbbr": "new-hbbr", "relay-agent": "new-agent"} {
		data, err := os.ReadFile(filepath.Join(staging, name))
		if err != nil || string(data) != want {
			t.Errorf("%s = %q, %v; want %q", name, data, err, want)
		}
	}
	// Nothing escaped into the parent of staging.
	parent := filepath.Dir(staging)
	for _, escaped := range []string{"agent.json", "id_ed25519", "relay.env"} {
		if _, err := os.Stat(filepath.Join(parent, escaped)); err == nil {
			t.Errorf("traversal entry wrote %s outside staging", escaped)
		}
	}
}

func TestExtractRelayBinariesRejects(t *testing.T) {
	// Missing a whitelisted binary.
	zipPath := writeTestZip(t,
		map[string]string{"pkg/hbbr": "x"},
		[]string{"pkg/hbbr"})
	if err := extractRelayBinaries(zipPath, t.TempDir(), []string{"hbbr", "relay-agent"}); err == nil {
		t.Error("missing relay-agent accepted")
	}
	// Duplicate whitelisted binary is ambiguous.
	zipPath = writeTestZip(t,
		map[string]string{"a/hbbr": "x", "b/hbbr": "y", "a/relay-agent": "z"},
		[]string{"a/hbbr", "b/hbbr", "a/relay-agent"})
	if err := extractRelayBinaries(zipPath, t.TempDir(), []string{"hbbr", "relay-agent"}); err == nil {
		t.Error("duplicate hbbr accepted")
	}
	// Not a zip at all.
	notZip := filepath.Join(t.TempDir(), "pkg.zip")
	if err := os.WriteFile(notZip, []byte("hello"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := extractRelayBinaries(notZip, t.TempDir(), []string{"hbbr", "relay-agent"}); err == nil {
		t.Error("non-zip accepted")
	}
}

func TestReplaceAndRollbackBinaries(t *testing.T) {
	dir := t.TempDir()
	staging := t.TempDir()
	names := []string{"hbbr", "relay-agent"}
	for _, n := range names {
		if err := os.WriteFile(filepath.Join(dir, n), []byte("old-"+n), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(staging, n), []byte("new-"+n), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	// Registration/config files must be untouched by replace+rollback.
	if err := os.WriteFile(filepath.Join(dir, "agent.json"), []byte("creds"), 0o600); err != nil {
		t.Fatal(err)
	}

	if err := replaceBinaries(dir, staging, names); err != nil {
		t.Fatal(err)
	}
	for _, n := range names {
		data, _ := os.ReadFile(filepath.Join(dir, n))
		if string(data) != "new-"+n {
			t.Errorf("after replace %s = %q", n, data)
		}
		bak, _ := os.ReadFile(filepath.Join(dir, n+".bak"))
		if string(bak) != "old-"+n {
			t.Errorf("backup %s.bak = %q", n, bak)
		}
	}

	if err := rollbackBinaries(dir, names); err != nil {
		t.Fatal(err)
	}
	for _, n := range names {
		data, _ := os.ReadFile(filepath.Join(dir, n))
		if string(data) != "old-"+n {
			t.Errorf("after rollback %s = %q", n, data)
		}
	}
	data, _ := os.ReadFile(filepath.Join(dir, "agent.json"))
	if string(data) != "creds" {
		t.Errorf("agent.json touched: %q", data)
	}
}

func TestUpdateLockExclusive(t *testing.T) {
	dir := t.TempDir()
	release, err := acquireUpdateLock(dir)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := acquireUpdateLock(dir); err == nil {
		t.Fatal("second lock acquisition succeeded")
	}
	release()
	release2, err := acquireUpdateLock(dir)
	if err != nil {
		t.Fatalf("lock after release: %v", err)
	}
	release2()
}

func TestPlatformConsistentAndLibcProbe(t *testing.T) {
	cases := []struct {
		platform, goos, goarch string
		want                   bool
	}{
		{"windows-x86_64", "windows", "amd64", true},
		{"windows-x86_64", "linux", "amd64", false},
		{"linux-x86_64-glibc", "linux", "amd64", true},
		{"linux-aarch64-musl", "linux", "arm64", true},
		{"linux-aarch64-glibc", "linux", "arm64", true},
		{"linux-aarch64-musl", "linux", "amd64", false},
		{"linux-armv7", "linux", "arm", false},
	}
	for _, c := range cases {
		if got := platformConsistent(c.platform, c.goos, c.goarch); got != c.want {
			t.Errorf("platformConsistent(%q,%q,%q) = %v, want %v", c.platform, c.goos, c.goarch, got, c.want)
		}
	}

	musl := func(p string) bool { return p == "/lib/ld-musl-aarch64.so.1" }
	if got := detectAarch64Libc(musl); got != "musl" {
		t.Errorf("musl probe = %q", got)
	}
	glibc := func(p string) bool { return p == "/lib64/ld-linux-aarch64.so.1" }
	if got := detectAarch64Libc(glibc); got != "glibc" {
		t.Errorf("glibc probe = %q", got)
	}
	none := func(string) bool { return false }
	if got := detectAarch64Libc(none); got != "" {
		t.Errorf("empty probe = %q", got)
	}
}

func TestParseReleaseJSON(t *testing.T) {
	h := strings.Repeat("a", 64)
	doc := []byte(`{
		"tag_name": "v1.0.6",
		"assets": [
			{"name": "vantdesk-relay-linux-aarch64-musl-v1.0.6.zip",
			 "browser_download_url": "https://github.com/wirh/vantdesk/releases/download/v1.0.6/vantdesk-relay-linux-aarch64-musl-v1.0.6.zip",
			 "size": 12345, "digest": "sha256:` + h + `"},
			{"name": "SHA256SUMS.txt",
			 "browser_download_url": "https://github.com/wirh/vantdesk/releases/download/v1.0.6/SHA256SUMS.txt",
			 "size": 100}
		]
	}`)
	info, found, err := parseReleaseJSON(doc, "linux-aarch64-musl")
	if err != nil || !found {
		t.Fatalf("parse = %+v found=%v err=%v", info, found, err)
	}
	if info.Tag != "v1.0.6" || info.Version != "1.0.6" || info.Asset.Size != 12345 {
		t.Errorf("info = %+v", info)
	}
	if parseAssetDigest(info.Asset.Digest) != h {
		t.Errorf("digest = %q", info.Asset.Digest)
	}
	if !strings.HasSuffix(info.SumsURL, "/v1.0.6/SHA256SUMS.txt") {
		t.Errorf("sums URL = %q", info.SumsURL)
	}

	// Platform without a package in this release.
	if _, found, err := parseReleaseJSON(doc, "windows-x86_64"); err != nil || found {
		t.Errorf("missing platform: found=%v err=%v", found, err)
	}
	// Preview tag is not a formal release.
	preview := []byte(`{"tag_name":"v1.0.6-preview","assets":[]}`)
	if _, _, err := parseReleaseJSON(preview, "windows-x86_64"); err == nil {
		t.Error("preview tag accepted as formal")
	}
	// Asset URL outside the project download path is refused.
	evil := []byte(`{"tag_name":"v1.0.6","assets":[
		{"name":"vantdesk-relay-windows-x86_64-v1.0.6.zip",
		 "browser_download_url":"https://evil.example/pkg.zip","size":1}]}`)
	if _, _, err := parseReleaseJSON(evil, "windows-x86_64"); err == nil {
		t.Error("off-project asset URL accepted")
	}
}

func TestTagExtraction(t *testing.T) {
	if got := tagFromURL("https://github.com/wirh/vantdesk/releases/tag/v1.0.6"); got != "v1.0.6" {
		t.Errorf("tagFromURL = %q", got)
	}
	if got := tagFromURL("https://github.com/wirh/vantdesk/releases/tag/v1.0.6-preview"); got != "" {
		t.Errorf("tagFromURL preview = %q, want empty", got)
	}
	if got := tagFromURL("https://github.com/wirh/vantdesk/releases"); got != "" {
		t.Errorf("tagFromURL no tag = %q", got)
	}
	html := `<a href="/wirh/vantdesk/releases/tag/v1.0.6">v1.0.6</a>`
	if got := tagFromHTML(html); got != "v1.0.6" {
		t.Errorf("tagFromHTML = %q", got)
	}
}
