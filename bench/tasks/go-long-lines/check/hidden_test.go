package summary

import (
	"errors"
	"io"
	"maps"
	"strings"
	"testing"
	"testing/iotest"
)

func check(t *testing.T, name, log string, levels map[string]int, broken, longest int) {
	t.Helper()
	for _, r := range []io.Reader{strings.NewReader(log), iotest.DataErrReader(strings.NewReader(log))} {
		s, err := Summarize(r)
		if err != nil || !maps.Equal(s.Levels, levels) || s.Broken != broken || s.Longest != longest {
			t.Errorf("%s: got %v %d %d %v, want %v %d %d", name, s.Levels, s.Broken, s.Longest, err, levels, broken, longest)
		}
	}
}

func TestSummarize(t *testing.T) {
	type m = map[string]int
	check(t, "plain", "{\"level\":\"INFO\"}\n{\"level\":\"info\"}\r\n{\"level\":\"warn\"}", m{"info": 2, "warn": 1}, 0, 16)
	check(t, "empty", "", m{}, 0, 0)
	check(t, "blank", "\n   \n\r\n\t\n{}\n", m{"unknown": 1}, 0, 3)
	check(t, "broken", "x\nnull\n7\n[]\n\"a\"\n{\"level\":3}\n{} {}\n{\"level\":\"\"}\n {\"level\":\"e\"} \n", m{"unknown": 1, "e": 1}, 7, 15)
	for _, size := range []int{70_000, 5_000_000} {
		big := `{"level":"error","trace":"` + strings.Repeat("x", size) + `"}`
		check(t, "long", "{\"level\":\"a\"}\n"+big+"\n{\"level\":\"b\"}\n", m{"a": 1, "error": 1, "b": 1}, 0, len(big))
	}
	check(t, "long junk", strings.Repeat("y", 3_000_000)+"\r\n{}\n", m{"unknown": 1}, 1, 3_000_000)
}

func TestReadError(t *testing.T) {
	boom := errors.New("disk gone")
	s, err := Summarize(io.MultiReader(strings.NewReader("{\"level\":\"a\"}\n{\"level\":\"b\"}"), iotest.ErrReader(boom)))
	if !errors.Is(err, boom) || !maps.Equal(s.Levels, map[string]int{"a": 1}) || s.Broken != 0 {
		t.Error(s, err)
	}
	if _, err := Summarize(iotest.ErrReader(io.ErrUnexpectedEOF)); !errors.Is(err, io.ErrUnexpectedEOF) {
		t.Error("a truncated stream is an error, got", err)
	}
}
