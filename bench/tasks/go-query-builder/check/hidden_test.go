package query

import (
	"fmt"
	"testing"
)

func is(t *testing.T, q *Query, sql string, args ...any) {
	t.Helper()
	for range 2 { // asking twice must not change the answer
		if got := q.SQL(); got != sql {
			t.Fatalf("\n got %s\nwant %s", got, sql)
		}
		if got := q.Args(); fmt.Sprint(got...) != fmt.Sprint(args...) || len(got) != len(args) {
			t.Fatalf("%s\n got %v\nwant %v", sql, got, args)
		}
	}
}

func TestSiblings(t *testing.T) {
	base := From("t")
	for n := range 12 {
		a := base.Where("a = ?", 1)
		b := base.Where("b = ?", 2)
		c := base.In("c", []any{3, 4})
		limited := base.Limit(5)
		is(t, a, base.SQL()+and(n)+"a = ?", append(base.Args(), 1)...)
		is(t, b, base.SQL()+and(n)+"b = ?", append(base.Args(), 2)...)
		is(t, c, base.SQL()+and(n)+"c IN (?, ?)", append(base.Args(), 3, 4)...)
		is(t, limited, base.SQL()+" LIMIT ?", append(base.Args(), 5)...)
		base = base.Where(fmt.Sprintf("x%d = ?", n), n)
	}
}

func and(n int) string {
	if n == 0 {
		return " WHERE "
	}
	return " AND "
}

func TestReceiverStays(t *testing.T) {
	base := From("t").Where("a = ?", 1)
	ordered := base.OrderBy("a", "b DESC")
	limited := ordered.Limit(3)
	other := ordered.OrderBy("c")
	is(t, base, "SELECT * FROM t WHERE a = ?", 1)
	is(t, ordered, "SELECT * FROM t WHERE a = ? ORDER BY a, b DESC", 1)
	is(t, limited, "SELECT * FROM t WHERE a = ? ORDER BY a, b DESC LIMIT ?", 1, 3)
	is(t, other, "SELECT * FROM t WHERE a = ? ORDER BY c", 1)
	is(t, limited.Limit(0), "SELECT * FROM t WHERE a = ? ORDER BY a, b DESC", 1)
	is(t, limited.Where("z = ?", 9), "SELECT * FROM t WHERE a = ? AND z = ? ORDER BY a, b DESC LIMIT ?", 1, 9, 3)
}

func TestCallersSlices(t *testing.T) {
	values, columns := []any{1, 2}, []string{"a", "b"}
	in, where, order := From("t").In("c", values), From("t").Where("a = ? OR b = ?", values...), From("t").OrderBy(columns...)
	values[0], columns[0] = 99, "zzz"
	is(t, in, "SELECT * FROM t WHERE c IN (?, ?)", 1, 2)
	is(t, where, "SELECT * FROM t WHERE a = ? OR b = ?", 1, 2)
	is(t, order, "SELECT * FROM t ORDER BY a, b")
	in.Args()[0] = 77
	_ = append(in.Args()[:1], 55)
	is(t, in, "SELECT * FROM t WHERE c IN (?, ?)", 1, 2)
	is(t, From("t").In("c", nil).Where("d = ?", 4), "SELECT * FROM t WHERE 1 = 0 AND d = ?", 4)
}
