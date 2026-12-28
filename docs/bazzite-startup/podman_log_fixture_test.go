//go:build !remote && linux && systemd

// Which stored `container_setup_done` lines Podman's own log reader hands on. Evidence for
// ../bazzite-startup.md. Run it with podman_fixtures.py, which points the reader at a temporary folder.
// The machine's own journal is neither read nor written.

package libpod

import (
	"context"
	"encoding/binary"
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
	dir := os.Getenv("FIXTURE_JOURNAL")
	if dir == "" {
		t.Fatal("run this with podman_fixtures.py")
	}

	t.Setenv("_CONTAINERS_ROOTLESS_UID", "1000")
	box, other := strings.Repeat("a", 64), strings.Repeat("b", 64)
	// Podman notes StartedAt only after the runtime has started the container, so the line can be dated before it.
	since := time.Date(2026, 1, 1, 12, 0, 0, 0, time.UTC)
	startedAt := since.Add(1400 * time.Millisecond)
	const marker = "container_setup_done\n" // conmon stores the newline.
	entries := []struct {
		what, id, uid string
		at            time.Duration
		shown         bool
	}{
		{"a second before --since", box, "1000", -time.Second, false},
		{"at --since", box, "1000", 0, true},
		{"after --since, before StartedAt", box, "1000", 900 * time.Millisecond, true},
		{"another container id, same name", other, "1000", 2 * time.Second, false},
		{"another _UID", box, "1001", 3 * time.Second, false},
		{"this container, after --since", box, "1000", 4 * time.Second, true},
	}
	var in strings.Builder
	for i, e := range entries {
		us := since.Add(e.at).UnixMicro()
		fmt.Fprintf(&in, "__REALTIME_TIMESTAMP=%d\n__MONOTONIC_TIMESTAMP=%d\n_BOOT_ID=%s\n_UID=%s\nPRIORITY=6\nCONTAINER_NAME=claude\nCONTAINER_ID_FULL=%s\nMESSAGE\n",
			us, 1000000*(i+1), strings.Repeat("c", 32), e.uid, e.id)
		// The export format needs a length for a value that holds a newline.
		binary.Write(&in, binary.LittleEndian, uint64(len(marker)))
		in.WriteString(marker + "\n\n")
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
		state:   &ContainerState{State: define.ContainerStateExited, StartedTime: startedAt},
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
	got := map[time.Duration]bool{}
	for line := range lines {
		if line.Msg != "container_setup_done" {
			t.Errorf("unexpected line %q", line.Msg)
		}
		got[line.Time.Sub(since)] = true
	}
	for _, e := range entries {
		t.Logf("%-34s stored, handed on=%v", e.what, got[e.at])
		if got[e.at] != e.shown {
			t.Errorf("%s: expected %v", e.what, e.shown)
		}
	}
}
