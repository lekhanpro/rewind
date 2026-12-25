// Package first races sources for an answer.
package first

import (
	"context"
	"errors"
	"fmt"
)

var ErrNoSources = errors.New("no sources")

type Source func(ctx context.Context) (string, error)

type result struct {
	value string
	err   error
}

func First(ctx context.Context, sources ...Source) (string, error) {
	if len(sources) == 0 {
		return "", ErrNoSources
	}
	running, cancel := context.WithCancel(ctx)
	defer cancel()
	// Room for all, so that late sources never block.
	results := make(chan result, len(sources))
	for _, source := range sources {
		go func() {
			value, err := call(running, source)
			results <- result{value, err}
		}()
	}
	var failures []error
	for range sources {
		select {
		case r := <-results:
			if r.err == nil {
				return r.value, nil
			}
			failures = append(failures, r.err)
		case <-ctx.Done():
			return "", ctx.Err()
		}
	}
	// Sources that noticed the end of ctx first must not hide it.
	if ctx.Err() != nil {
		return "", ctx.Err()
	}
	return "", errors.Join(failures...)
}

func call(ctx context.Context, source Source) (value string, err error) {
	defer func() {
		if p := recover(); p != nil {
			err = fmt.Errorf("source panicked: %v", p)
		}
	}()
	return source(ctx)
}
