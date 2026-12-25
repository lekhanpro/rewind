// Package summary counts what is in a log.
package summary

import (
	"bufio"
	"encoding/json"
	"io"
)

type Summary struct {
	Levels  map[string]int
	Broken  int
	Longest int
}

func Summarize(r io.Reader) (Summary, error) {
	s := Summary{Levels: map[string]int{}}
	scanner := bufio.NewScanner(r)
	for scanner.Scan() {
		line := scanner.Bytes()
		if len(line) == 0 {
			continue
		}
		s.Longest = max(s.Longest, len(line))
		var record struct{ Level string }
		if json.Unmarshal(line, &record) != nil {
			s.Broken++
			continue
		}
		s.Levels[record.Level]++
	}
	return s, nil
}
