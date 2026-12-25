package cache

import (
	"fmt"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func fixed(ttl time.Duration) (*Cache, *atomic.Int64) {
	c := New(ttl, time.Hour)
	at := new(atomic.Int64)
	c.now = func() time.Time { return time.Unix(0, at.Load()) }
	return c, at
}

func TestExpiry(t *testing.T) {
	c, at := fixed(10)
	defer c.Close()
	c.Set("a", "1")
	at.Store(9)
	c.Set("b", "2")
	if v, ok := c.GetOrSet("a", "x"); !ok || v != "1" {
		t.Fatal("a should live", v, ok)
	}
	if c.Len() != 2 {
		t.Fatal("len", c.Len())
	}
	at.Store(10)
	if _, ok := c.Get("a"); ok {
		t.Fatal("a lives at its expiry, or GetOrSet extended it")
	}
	at.Store(12)
	c.Set("c", "3")
	at.Store(19)
	if c.Len() != 1 {
		t.Fatal("len counts expired entries:", c.Len())
	}
	if n := c.Sweep(); n < 1 || n > 2 || c.Sweep() != 0 {
		t.Fatal("sweep", n)
	}
	if v, ok := c.GetOrSet("a", "new"); ok || v != "new" {
		t.Fatal("GetOrSet on an expired entry", v, ok)
	}
	if v, ok := c.Get("a"); !ok || v != "new" {
		t.Fatal("get", v, ok)
	}
}

func TestOneCreator(t *testing.T) {
	c, _ := fixed(time.Hour)
	defer c.Close()
	c.now = func() time.Time { runtime.Gosched(); return time.Unix(0, 0) }
	for round := range 300 {
		key := fmt.Sprint(round)
		var created atomic.Int32
		var wg sync.WaitGroup
		start := make(chan struct{})
		for i := range 8 {
			wg.Add(1)
			go func() {
				defer wg.Done()
				<-start
				if _, ok := c.GetOrSet(key, fmt.Sprint(i)); !ok {
					created.Add(1)
				}
			}()
		}
		close(start)
		wg.Wait()
		if created.Load() != 1 {
			t.Fatal(created.Load(), "creators")
		}
	}
}

func TestEverythingAtOnce(t *testing.T) {
	c := New(time.Millisecond, time.Millisecond)
	var wg sync.WaitGroup
	for i := range 8 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for n := range 2000 {
				key := fmt.Sprint(n % 7)
				switch (n + i) % 5 {
				case 0:
					c.Set(key, "v")
				case 1:
					c.Get(key)
				case 2:
					c.GetOrSet(key, "w")
				case 3:
					c.Len()
				case 4:
					c.Sweep()
				}
			}
		}()
	}
	wg.Wait()
	for range 4 {
		wg.Add(1)
		go func() { defer wg.Done(); c.Close() }()
	}
	wg.Wait()
	c.Close()
	stacks := make([]byte, 1<<20)
	if s := string(stacks[:runtime.Stack(stacks, true)]); strings.Contains(s, "cache.New") {
		t.Fatal("the sweeper still runs after Close:\n", s)
	}
	c.Set("after", "x")
	c.Get("after")
}

func TestClockMayUseTheCache(t *testing.T) {
	c, _ := fixed(10)
	defer c.Close()
	depth := 0
	c.now = func() time.Time {
		if depth++; depth == 1 {
			c.Len()
		}
		depth--
		return time.Unix(0, 0)
	}
	done := make(chan struct{})
	go func() {
		c.Set("a", "1")
		c.Get("a")
		c.GetOrSet("a", "2")
		c.Len()
		c.Sweep()
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("deadlock: the lock is held while calling now")
	}
}
