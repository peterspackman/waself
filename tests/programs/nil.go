// Nil pointers in Go: it relies on the fault, and looks for its functions by where that was.
package main

import (
	"fmt"
	"sync"
)

type T struct {
	pad [10]int
	v   int
	n   *T
}
type I interface{ get() int }

func (t *T) get() int { return t.v }

func try(name string, f func() int) {
	defer func() {
		if r := recover(); r != nil {
			fmt.Println(name, "recovered:", r)
		}
	}()
	fmt.Println(name, f())
}

func main() {
	var p *T
	var m map[string]int
	var f func() int
	var i I
	good := &T{v: 5}
	try("field", func() int { return p.v })
	try("good", func() int { return good.v })
	try("next", func() int { return good.n.v })
	try("method", func() int { return I(p).get() })
	try("no interface", func() int { return i.get() })
	try("function", func() int { return f() })
	try("map", func() int { return m["x"] })
	try("map store", func() int { m["x"] = 1; return 1 })
	try("write", func() int { p.v = 3; return 1 })
	try("index", func() int { return []int{1, 2}[len(good.pad)] })
	try("divide", func() int { return 1 / m["x"] })
	var wg sync.WaitGroup
	sum := make([]int, 50)
	for k := range sum {
		wg.Add(1)
		go func() {
			defer wg.Done()
			defer func() { recover(); sum[k]++ }()
			sum[k] = k
			sum[k] += p.n.v
		}()
	}
	wg.Wait()
	t := 0
	for _, x := range sum {
		t += x
	}
	fmt.Println(t)
	fmt.Println(p.v)
}
