// Package summary counts what is in a log.
package summary

import (
	"bufio"
	"encoding/json"
	"io"
	"strings"
)

type Summary struct {
	Levels  map[string]int
	Broken  int
	Longest int
}

func Summarize(r io.Reader) (Summary, error) {
	s := Summary{Levels: map[string]int{}}
	scanner := bufio.NewScanner(r)
	scanner.Buffer(nil, 1024*1024)
	for scanner.Scan() {
		line := scanner.Bytes()
		s.Longest = max(s.Longest, len(line))
		if len(strings.TrimSpace(string(line))) == 0 {
			continue
		}
		var record struct{ Level string }
		if line[0] != '{' || json.Unmarshal(line, &record) != nil {
			s.Broken++
			continue
		}
		level := strings.ToLower(record.Level)
		if level == "" {
			level = "unknown"
		}
		s.Levels[level]++
	}
	return s, scanner.Err()
}
