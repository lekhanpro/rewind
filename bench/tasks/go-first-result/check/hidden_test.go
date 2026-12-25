package first

import (
	"context"
	"errors"
	"runtime"
	"testing"
	"time"
)

func within(t *testing.T, ctx context.Context, sources ...Source) (string, error) {
	t.Helper()
	type out struct {
		v   string
		err error
	}
	done := make(chan out, 1)
	go func() {
		v, err := First(ctx, sources...)
		done <- out{v, err}
	}()
	select {
	case o := <-done:
		return o.v, o.err
	case <-time.After(2 * time.Second):
		t.Fatal("First hangs")
		panic("unreachable")
	}
}

func say(v string) Source { return func(context.Context) (string, error) { return v, nil } }
func fail(e error) Source { return func(context.Context) (string, error) { return "", e } }

func TestLosersAreCancelled(t *testing.T) {
	before := runtime.NumGoroutine()
	for range 50 {
		seen := make(chan context.Context, 1)
		stopped := make(chan struct{})
		slow := func(ctx context.Context) (string, error) {
			seen <- ctx
			select {
			case <-ctx.Done():
				close(stopped)
				return "late", nil
			case <-time.After(5 * time.Second):
				return "", errors.New("never cancelled")
			}
		}
		fast := func(context.Context) (string, error) {
			seen <- <-seen // wait until slow runs
			return "fast", nil
		}
		v, err := within(t, context.Background(), slow, fast)
		if v != "fast" || err != nil {
			t.Fatal(v, err)
		}
		if (<-seen).Err() == nil {
			t.Fatal("a slow source was not cancelled when First returned")
		}
		<-stopped
	}
	for range 200 {
		if runtime.NumGoroutine() <= before+1 {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("goroutines leak:", before, "->", runtime.NumGoroutine())
}

func TestFailures(t *testing.T) {
	a, b := errors.New("a"), errors.New("b")
	if _, err := within(t, context.Background(), fail(a), fail(b)); !errors.Is(err, a) || !errors.Is(err, b) {
		t.Fatal(err)
	}
	if v, err := within(t, context.Background(), fail(a), say("x")); v != "x" || err != nil {
		t.Fatal(v, err)
	}
	if _, err := within(t, context.Background()); !errors.Is(err, ErrNoSources) {
		t.Fatal(err)
	}
	boom := func(context.Context) (string, error) { panic("boom") }
	if v, err := within(t, context.Background(), boom, say("x")); v != "x" || err != nil {
		t.Fatal(v, err)
	}
	if v, err := within(t, context.Background(), boom, fail(a)); v != "" || !errors.Is(err, a) {
		t.Fatal(v, err)
	}
}

func TestCallerGivesUp(t *testing.T) {
	stubborn := make(chan struct{})
	defer close(stubborn)
	deaf := func(context.Context) (string, error) { <-stubborn; return "", nil }
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if _, err := within(t, ctx, deaf, deaf); err != context.DeadlineExceeded {
		t.Fatal(err)
	}
}
