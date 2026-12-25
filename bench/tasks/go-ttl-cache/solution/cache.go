// Package cache is a small in-memory cache with expiry.
package cache

import (
	"sync"
	"time"
)

type entry struct {
	value   string
	expires time.Time
}

func (e entry) live(now time.Time) bool { return now.Before(e.expires) }

type Cache struct {
	ttl time.Duration
	now func() time.Time

	mu      sync.Mutex
	entries map[string]entry

	stop    chan struct{}
	stopped chan struct{}
	once    sync.Once
}

// New starts a cache that sweeps itself every interval.
func New(ttl, interval time.Duration) *Cache {
	c := &Cache{
		ttl: ttl, now: time.Now, entries: map[string]entry{},
		stop: make(chan struct{}), stopped: make(chan struct{}),
	}
	go func() {
		defer close(c.stopped)
		ticker := time.NewTicker(interval)
		defer ticker.Stop()
		for {
			select {
			case <-ticker.C:
				c.Sweep()
			case <-c.stop:
				return
			}
		}
	}()
	return c
}

func (c *Cache) Get(key string) (string, bool) {
	now := c.now()
	c.mu.Lock()
	defer c.mu.Unlock()
	if e, ok := c.entries[key]; ok && e.live(now) {
		return e.value, true
	}
	return "", false
}

func (c *Cache) Set(key, value string) {
	expires := c.now().Add(c.ttl)
	c.mu.Lock()
	defer c.mu.Unlock()
	c.entries[key] = entry{value, expires}
}

func (c *Cache) GetOrSet(key, value string) (string, bool) {
	now := c.now()
	c.mu.Lock()
	defer c.mu.Unlock()
	if e, ok := c.entries[key]; ok && e.live(now) {
		return e.value, true
	}
	c.entries[key] = entry{value, now.Add(c.ttl)}
	return value, false
}

func (c *Cache) Len() int {
	now := c.now()
	c.mu.Lock()
	defer c.mu.Unlock()
	n := 0
	for _, e := range c.entries {
		if e.live(now) {
			n++
		}
	}
	return n
}

func (c *Cache) Sweep() int {
	now := c.now()
	c.mu.Lock()
	defer c.mu.Unlock()
	n := 0
	for key, e := range c.entries {
		if !e.live(now) {
			delete(c.entries, key)
			n++
		}
	}
	return n
}

// Close stops the sweeper and waits for it.
func (c *Cache) Close() {
	c.once.Do(func() { close(c.stop) })
	<-c.stopped
}
