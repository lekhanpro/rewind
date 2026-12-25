// Package summary counts what is in a log.
package summary

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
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
	reader := bufio.NewReader(r)
	for {
		line, err := reader.ReadBytes('\n')
		if err != nil && !errors.Is(err, io.EOF) {
			return s, err
		}
		if len(line) > 0 {
			line = bytes.TrimSuffix(line, []byte("\n"))
			s.add(bytes.TrimSuffix(line, []byte("\r")))
		}
		if err != nil {
			return s, nil
		}
	}
}

func (s *Summary) add(line []byte) {
	s.Longest = max(s.Longest, len(line))
	line = bytes.TrimSpace(line)
	if len(line) == 0 {
		return
	}
	var record struct{ Level string }
	// Unmarshal takes null for any struct.
	if line[0] != '{' || json.Unmarshal(line, &record) != nil {
		s.Broken++
		return
	}
	level := strings.ToLower(record.Level)
	if level == "" {
		level = "unknown"
	}
	s.Levels[level]++
}
