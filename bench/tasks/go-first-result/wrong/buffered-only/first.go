// Package first races sources for an answer.
package first

import (
	"context"
	"errors"
)

var ErrNoSources = errors.New("no sources")

type Source func(ctx context.Context) (string, error)

func First(ctx context.Context, sources ...Source) (string, error) {
	if len(sources) == 0 {
		return "", ErrNoSources
	}
	results := make(chan string, len(sources))
	failed := make(chan error, len(sources))
	for _, source := range sources {
		go func() {
			defer func() {
				if recover() != nil {
					failed <- errors.New("panic")
				}
			}()
			value, err := source(ctx)
			if err != nil {
				failed <- err
				return
			}
			results <- value
		}()
	}
	var errs []error
	for {
		select {
		case value := <-results:
			return value, nil
		case err := <-failed:
			errs = append(errs, err)
			if len(errs) == len(sources) {
				return "", errors.Join(errs...)
			}
		case <-ctx.Done():
			return "", ctx.Err()
		}
	}
}
