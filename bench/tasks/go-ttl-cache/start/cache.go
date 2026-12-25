// Package cache is a small in-memory cache with expiry.
package cache

import "time"

type entry struct {
	value   string
	expires time.Time
}

type Cache struct {
	ttl     time.Duration
	now     func() time.Time
	entries map[string]entry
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
	e, ok := c.entries[key]
	if !ok || c.now().After(e.expires) {
		delete(c.entries, key)
		return "", false
	}
	return e.value, true
}

func (c *Cache) Set(key, value string) {
	c.entries[key] = entry{value, c.now().Add(c.ttl)}
}

func (c *Cache) GetOrSet(key, value string) (string, bool) {
	if v, ok := c.Get(key); ok {
		return v, true
	}
	c.Set(key, value)
	return value, false
}

func (c *Cache) Len() int {
	return len(c.entries)
}

func (c *Cache) Sweep() int {
	n := 0
	for key, e := range c.entries {
		if c.now().After(e.expires) {
			delete(c.entries, key)
			n++
		}
	}
	return n
}

func (c *Cache) Close() {
	close(c.stop)
}
