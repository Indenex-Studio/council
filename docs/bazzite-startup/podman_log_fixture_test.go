//go:build !remote && linux && systemd

// Which stored `container_setup_done` lines Podman's own log reader hands on. Evidence for
// ../bazzite-startup.md. Put it in libpod/ like podman_fixture_test.go, add the tag `systemd`
// (needs libsystemd-dev and systemd-journal-remote) and run as root in a throwaway cloud container:
//
//	COUNCIL_FIXTURE_CLOUD=1 GOFLAGS=-mod=mod go test -tags "systemd exclude_graphdriver_btrfs containers_image_openpgp" ./libpod -run FixtureLog -v
//
// Podman always reads the machine's journal folder, so this writes made-up entries there and removes
// them again. It refuses to run where a journal exists. Never run it on the user's computer.
package libpod

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/containers/podman/v5/libpod/define"
	"github.com/containers/podman/v5/libpod/lock"
	"github.com/containers/podman/v5/libpod/logs"
	"go.podman.io/common/pkg/config"
)

type noState struct{ State }

func (noState) UpdateContainer(*Container) error { return nil }

func TestFixtureLogFilters(t *testing.T) {
	if os.Getenv("COUNCIL_FIXTURE_CLOUD") != "1" {
		t.Skip("only in a throwaway cloud container")
	}
	id, err := os.ReadFile("/etc/machine-id")
	if err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join("/var/log/journal", strings.TrimSpace(string(id)))
	for _, d := range []string{dir, filepath.Join("/run/log/journal", strings.TrimSpace(string(id)))} {
		if _, err := os.Stat(d); err == nil {
			t.Fatalf("%s exists: this machine has a journal", d)
		}
	}
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)

	t.Setenv("_CONTAINERS_ROOTLESS_UID", "1000")
	box, other := strings.Repeat("a", 64), strings.Repeat("b", 64)
	since := time.Date(2026, 1, 1, 12, 0, 0, 0, time.UTC)
	entries := []struct {
		what, id, uid string
		at            time.Duration
		shown         bool
	}{
		{"a second before --since", box, "1000", -time.Second, false},
		{"at --since", box, "1000", 0, true},
		{"another container id, same name", other, "1000", 2 * time.Second, false},
		{"another _UID", box, "1001", 3 * time.Second, false},
		{"this container, after --since", box, "1000", 4 * time.Second, true},
	}
	var in strings.Builder
	for i, e := range entries {
		us := since.Add(e.at).UnixMicro()
		fmt.Fprintf(&in, "__REALTIME_TIMESTAMP=%d\n__MONOTONIC_TIMESTAMP=%d\n_BOOT_ID=%s\n_UID=%s\nPRIORITY=6\nCONTAINER_NAME=claude\nCONTAINER_ID_FULL=%s\nMESSAGE=container_setup_done %s\n\n",
			us, 1000000*(i+1), strings.Repeat("c", 32), e.uid, e.id, e.what)
	}
	cmd := exec.Command("/usr/lib/systemd/systemd-journal-remote", "--output="+filepath.Join(dir, "system.journal"), "-")
	cmd.Stdin = strings.NewReader(in.String())
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("%v: %s", err, out)
	}

	locks, err := lock.NewInMemoryManager(1)
	if err != nil {
		t.Fatal(err)
	}
	l, err := locks.AllocateLock()
	if err != nil {
		t.Fatal(err)
	}
	c := &Container{
		config:  &ContainerConfig{ID: box},
		state:   &ContainerState{State: define.ContainerStateExited},
		runtime: &Runtime{state: noState{}, config: &config.Config{}},
		lock:    l, valid: true,
	}
	lines := make(chan *logs.LogLine, 20)
	var wg sync.WaitGroup
	if err := c.readFromJournal(context.Background(), &logs.LogOptions{Since: since, Tail: -1, WaitGroup: &wg}, lines, 0, ""); err != nil {
		t.Fatal(err)
	}
	wg.Wait()
	close(lines)
	got := map[string]bool{}
	for line := range lines {
		got[strings.TrimPrefix(line.Msg, "container_setup_done ")] = true
	}
	for _, e := range entries {
		t.Logf("%-34s stored, handed on=%v", e.what, got[e.what])
		if got[e.what] != e.shown {
			t.Errorf("%s: expected %v", e.what, e.shown)
		}
	}
}
