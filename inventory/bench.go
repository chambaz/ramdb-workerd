// Run via benchmark.py. Each client issues one request at a time.
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"sort"
	"sync"
	"time"
)

const lanes = 32
const size = 1 << 21

type offer struct{ SKU, Cents, Stock int }
type receipt struct {
	Status    string
	Remaining int
}
type query struct {
	body []byte
	want offer
}
type sample struct {
	write bool
	us    int64
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func encode(v any) []byte { b, e := json.Marshal(v); check(e); return b }
func price(sku int) int   { return 100 + sku*48271%10007 }
func quotes(width int, mixed bool) []query {
	qs := make([]query, size/width)
	for i := range qs {
		best := offer{0, 20000, 16}
		ids := make([]int, width)
		for j := range ids {
			// An odd multiplier permutes the entire power-of-two catalog.
			sku := (i*width + j) * 1375913 % size
			if mixed {
				if j == 0 {
					sku = i % lanes * 10007
				} else if price(sku) == 100 {
					sku++
				}
			}
			ids[j] = sku
			p := price(sku)
			if p < best.Cents || (p == best.Cents && sku < best.SKU) {
				best = offer{sku, p, 16}
			}
		}
		qs[i] = query{encode(map[string]any{"ids": ids, "units": 1}), best}
	}
	return qs
}
func post(client *http.Client, path string, body []byte, out any) int64 {
	start := time.Now()
	r, e := client.Post(os.Args[1]+"/api/"+path, "application/json", bytes.NewReader(body))
	check(e)
	b, e := io.ReadAll(r.Body)
	check(e)
	check(r.Body.Close())
	elapsed := time.Since(start).Microseconds()
	if r.StatusCode != 200 {
		panic(fmt.Sprint(r.StatusCode, string(b)))
	}
	check(json.Unmarshal(b, out))
	return elapsed
}
func quote(c *http.Client, q query) int64 {
	var got offer
	us := post(c, "quote", q.body, &got)
	if got != q.want {
		panic(fmt.Sprintf("quote %v expected %v", got, q.want))
	}
	return us
}
func changes(c *http.Client, sku, seq, n int) int64 {
	var commands []map[string]any
	for j := 0; j < n; j++ {
		step := seq*n + j
		cmd := map[string]any{"sku": sku, "units": 1, "id": fmt.Sprintf("buy-%d-%d", sku, step)}
		if step%2 == 0 {
			cmd["op"] = "reserve"
			cmd["cents"] = price(sku)
		} else {
			cmd["op"] = "restock"
		}
		commands = append(commands, cmd)
	}
	var got []receipt
	us := post(c, "changes", encode(commands), &got)
	if len(got) != n {
		panic("receipt count")
	}
	for j, r := range got {
		if r.Status != "applied" || r.Remaining != 15+(seq*n+j)%2 {
			panic(fmt.Sprint(r))
		}
	}
	return us
}

func phase(name string, width int, duration time.Duration) {
	mixed, hot := name == "mixed", name == "batch"
	var qs []query
	if !hot {
		qs = quotes(width, mixed)
	}
	var runs [lanes][]sample
	var ready, done sync.WaitGroup
	ready.Add(lanes)
	done.Add(lanes)
	start := make(chan struct{})
	var until time.Time
	var audit [lanes]query
	for id := range runs {
		go func(id int) {
			defer done.Done()
			tr := &http.Transport{}
			defer tr.CloseIdleConnections()
			client := &http.Client{Transport: tr, Timeout: 30 * time.Second}
			sku := id * 10007
			if hot {
				sku = 500000 + id
			}
			q := query{encode(map[string]any{"ids": []int{sku}, "units": 1}), offer{sku, price(sku), 16}}
			quote(client, q)
			ready.Done()
			<-start
			reads, writes := 0, 0
			var samples []sample
			for (hot && writes < 320) || (!hot && time.Now().Before(until)) {
				write := hot || (mixed && (reads+writes+id)%5 == 4)
				var us int64
				if write {
					n := 1
					if hot {
						n = 127
					}
					us = changes(client, sku, writes, n)
					writes++
					q.want.Stock = 16 - writes%2
				} else {
					next := qs[((reads*lanes)+id)%len(qs)]
					next.want.Stock = q.want.Stock
					us = quote(client, next)
					reads++
				}
				samples = append(samples, sample{write, us})
			}
			runs[id] = samples
			audit[id] = q
		}(id)
	}
	ready.Wait()
	begin := time.Now()
	until = begin.Add(duration)
	close(start)
	done.Wait()
	elapsed := time.Since(begin).Seconds()
	for _, q := range audit {
		quote(http.DefaultClient, q)
	}
	result := map[string]any{"phase": name, "seconds": elapsed}
	total := 0
	for _, write := range []bool{false, true} {
		var times []int64
		for _, run := range runs {
			for _, s := range run {
				if s.write == write {
					times = append(times, s.us)
				}
			}
		}
		n := len(times)
		if n == 0 {
			continue
		}
		total += n
		sort.Slice(times, func(i, j int) bool { return times[i] < times[j] })
		key := "read"
		if write {
			key = "write"
		}
		result[key] = map[string]any{"count": n, "p50_us": times[(n-1)/2], "p99_us": times[(99*n-1)/100]}
	}
	result["rps"] = float64(total) / elapsed
	fmt.Println(string(encode(result)))
}
func main() {
	if len(os.Args) == 2 {
		phase("128", 128, 4*time.Second)
		phase("1024", 1024, 4*time.Second)
		phase("mixed", 128, 8*time.Second)
		return
	}
	phase("batch", 0, 0)
}
