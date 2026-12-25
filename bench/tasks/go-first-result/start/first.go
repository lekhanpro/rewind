// Package first races sources for an answer.
package first

import (
	"context"
	"errors"
)

var ErrNoSources = errors.New("no sources")

type Source func(ctx context.Context) (string, error)

func First(ctx context.Context, sources ...Source) (string, error) {
	results := make(chan string)
	for _, source := range sources {
		go func() {
			value, err := source(ctx)
			if err == nil {
				results <- value
			}
		}()
	}
	return <-results, nil
}
