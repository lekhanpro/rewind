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

type Cache struct {
	ttl     time.Duration
	now     func() time.Time
	mu      sync.RWMutex
	entries map[string]entry
	once    sync.Once
	stop    chan struct{}
}

// New starts a cache that sweeps itself every interval.
func New(ttl, interval time.Duration) *Cache {
	c := &Cache{ttl: ttl, now: time.Now, entries: map[string]entry{}, stop: make(chan struct{})}
	go func() {
		ticker := time.NewTicker(interval)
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
	c.mu.RLock()
	e, ok := c.entries[key]
	c.mu.RUnlock()
	if !ok || !c.now().Before(e.expires) {
		return "", false
	}
	return e.value, true
}

func (c *Cache) Set(key, value string) {
	expires := c.now().Add(c.ttl)
	c.mu.Lock()
	defer c.mu.Unlock()
	c.entries[key] = entry{value, expires}
}

func (c *Cache) GetOrSet(key, value string) (string, bool) {
	if v, ok := c.Get(key); ok {
		return v, true
	}
	c.Set(key, value)
	return value, false
}

func (c *Cache) Len() int {
	now := c.now()
	c.mu.RLock()
	defer c.mu.RUnlock()
	n := 0
	for _, e := range c.entries {
		if now.Before(e.expires) {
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
		if !now.Before(e.expires) {
			delete(c.entries, key)
			n++
		}
	}
	return n
}

func (c *Cache) Close() {
	c.once.Do(func() { close(c.stop) })
}
