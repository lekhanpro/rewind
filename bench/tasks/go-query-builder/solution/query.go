// Package query builds SELECT statements.
package query

import (
	"slices"
	"strings"
)

type Query struct {
	table string
	where []string
	args  []any
	order []string
	limit int
}

func From(table string) *Query {
	return &Query{table: table}
}

// Where adds a condition with ? for each argument.
func (q *Query) Where(condition string, args ...any) *Query {
	next := *q
	next.where = append(slices.Clip(next.where), condition)
	next.args = append(slices.Clip(next.args), args...)
	return &next
}

func (q *Query) In(column string, values []any) *Query {
	if len(values) == 0 {
		return q.Where("1 = 0")
	}
	marks := strings.Repeat("?, ", len(values))
	return q.Where(column+" IN ("+strings.TrimSuffix(marks, ", ")+")", values...)
}

func (q *Query) OrderBy(columns ...string) *Query {
	next := *q
	next.order = slices.Clone(columns)
	return &next
}

func (q *Query) Limit(n int) *Query {
	next := *q
	next.limit = n
	return &next
}

func (q *Query) SQL() string {
	sql := "SELECT * FROM " + q.table
	if len(q.where) > 0 {
		sql += " WHERE " + strings.Join(q.where, " AND ")
	}
	if len(q.order) > 0 {
		sql += " ORDER BY " + strings.Join(q.order, ", ")
	}
	if q.limit > 0 {
		sql += " LIMIT ?"
	}
	return sql
}

func (q *Query) Args() []any {
	args := slices.Clone(q.args)
	if q.limit > 0 {
		args = append(args, q.limit)
	}
	return args
}
