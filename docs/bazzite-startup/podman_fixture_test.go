//go:build !remote

// Runs Podman's own start-up code on a container value that is only in memory. Evidence for
// ../bazzite-startup.md. It opens no Podman runtime, storage or container.
//
// Get Podman's source as a Go module zip (proxy.golang.org), unpack it in a folder of its own, put this
// file in libpod/ after removing the other *_test.go files there, and run:
//
//	GOFLAGS=-mod=mod go test -tags "exclude_graphdriver_btrfs containers_image_openpgp" ./libpod -run Fixture -v
//
// As written for v5.8.11. For v6.2.1 change the import to go.podman.io/podman/v6/libpod/define and
// mountStorage() to mountStorage(t.Context()).

package libpod

import (
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/containers/podman/v5/libpod/define"
	spec "github.com/opencontainers/runtime-spec/specs-go"
	"go.podman.io/storage/pkg/unshare"
)

func ctr(t *testing.T, state define.ContainerStatus) *Container {
	m := filepath.Join(t.TempDir(), "merged")
	if err := os.Mkdir(m, 0o755); err != nil {
		t.Fatal(err)
	}
	return &Container{
		config: &ContainerConfig{ID: "fixture", Spec: &spec.Spec{Process: &spec.Process{Cwd: "/"}, Root: &spec.Root{}},
			ContainerSecurityConfig: ContainerSecurityConfig{User: "root:root", AddCurrentUserPasswdEntry: true}},
		state: &ContainerState{State: state, Mounted: true, Mountpoint: m, BindMounts: map[string]string{}},
	}
}

func user1(t *testing.T) {
	t.Setenv("_CONTAINERS_USERNS_CONFIGURED", "done")
	t.Setenv("_CONTAINERS_ROOTLESS_UID", "65534")
	t.Setenv("_CONTAINERS_ROOTLESS_GID", "65534")
	if unshare.GetRootlessUID() != 65534 {
		t.Fatal("rootless uid not faked")
	}
}

func TestFixtureStaleMount(t *testing.T) {
	user1(t)
	c := ctr(t, define.ContainerStateStopped)
	got, err := c.mountStorage()
	t.Logf("Stopped, Mounted=true, nothing mounted: mountStorage -> trusted=%v err=%v", got == c.state.Mountpoint, err)
	if err != nil || got != c.state.Mountpoint {
		t.Fatal("expected the stale mount point to be trusted")
	}
	_, _, err = c.generatePasswdAndGroup()
	t.Logf("generatePasswdAndGroup -> %v", err)
	if !errors.Is(err, os.ErrNotExist) {
		t.Fatal("expected ENOENT")
	}
}

func TestFixtureOnlyPasswdMissing(t *testing.T) {
	user1(t)
	c := ctr(t, define.ContainerStateStopped)
	os.Mkdir(filepath.Join(c.state.Mountpoint, "etc"), 0o755)
	_, _, err := c.generatePasswdAndGroup()
	_, st := os.Stat(filepath.Join(c.state.Mountpoint, "etc/passwd"))
	t.Logf("/etc present, passwd missing -> err=%v, passwd created=%v", err, st == nil)
	if err != nil || st != nil {
		t.Fatal("expected Podman to create it")
	}
}

func TestFixtureExitedChecks(t *testing.T) {
	user1(t)
	c := ctr(t, define.ContainerStateExited)
	trusted := false
	func() {
		defer func() {
			if r := recover(); r != nil {
				t.Logf("Exited: goes on to mount again (stops at the missing runtime: %v)", r)
			}
		}()
		p, err := c.mountStorage()
		trusted = err == nil && p == c.state.Mountpoint
		t.Logf("Exited: err=%v trusted=%v", err, trusted)
	}()
	if trusted {
		t.Fatal("Exited must re-check the mount")
	}
}
