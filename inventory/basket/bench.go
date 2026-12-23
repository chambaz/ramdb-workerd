// Run via baskets.py. Every timed request is a new three-line order.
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

var count = 32768

type line struct {
	SKU   int `json:"sku"`
	Units int `json:"units"`
	Cents int `json:"cents"`
}
type order struct {
	ID    string  `json:"id"`
	Items [3]line `json:"items"`
}
type receipt struct {
	Status    string
	Remaining []int
	Index     int
	Reason    struct{ Status string }
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func post(c *http.Client, route string, v, out any) int64 {
	b, err := json.Marshal(v)
	check(err)
	start := time.Now()
	r, err := c.Post(os.Args[1]+"/api/"+route, "application/json", bytes.NewReader(b))
	check(err)
	data, err := io.ReadAll(r.Body)
	check(err)
	check(r.Body.Close())
	us := time.Since(start).Microseconds()
	if r.StatusCode != 200 {
		panic(string(data))
	}
	check(json.Unmarshal(data, out))
	return us
}
func stock(c *http.Client, sku int) int {
	var result *struct{ Stock int }
	post(c, "quote", map[string]any{"ids": []int{sku}, "units": 1}, &result)
	if result == nil {
		return 0
	}
	return result.Stock
}
func basket(id int, shared bool) order {
	if shared {
		id += count
	}
	b := order{ID: fmt.Sprintf("order-%06d", id)}
	for j := range b.Items {
		// Distinct records across both phases. Only the shared SKU repeats.
		sku := (3*id + j + 1) * 1375913 % (1 << 21)
		if j == 2 && shared {
			sku = 0
		}
		b.Items[j] = line{sku, 1, 100 + sku*48271%10007}
	}
	return b
}
func phase(shared bool) {
	var ready, done sync.WaitGroup
	ready.Add(lanes)
	done.Add(lanes)
	gate := make(chan struct{})
	times := make([]int64, count)
	left := make([]int, count)
	for lane := 0; lane < lanes; lane++ {
		go func(lane int) {
			defer done.Done()
			c := &http.Client{Transport: &http.Transport{}, Timeout: 30 * time.Second}
			defer c.CloseIdleConnections()
			if stock(c, basket(lane, shared).Items[0].SKU) != 16 {
				panic("bad seed")
			}
			ready.Done()
			<-gate
			for i := lane; i < count; i += lanes {
				b := basket(i, shared)
				var reply receipt
				times[i] = post(c, "basket", b, &reply)
				switch reply.Status {
				case "reserved":
					if len(reply.Remaining) != 3 || reply.Remaining[0] != 15 || reply.Remaining[1] != 15 || (!shared && reply.Remaining[2] != 15) {
						panic(reply)
					}
					left[i] = reply.Remaining[2]
				case "rejected":
					if !shared || reply.Index != 2 || reply.Reason.Status != "unavailable" {
						panic(reply)
					}
					left[i] = -1
				default:
					panic(reply)
				}
			}
		}(lane)
	}
	ready.Wait()
	start := time.Now()
	close(gate)
	done.Wait()
	seconds := time.Since(start).Seconds()
	winners := 0
	seen := make([]bool, count/2)
	c := &http.Client{Timeout: 30 * time.Second}
	for i, r := range left {
		want := 16
		if r >= 0 {
			winners++
			want = 15
			if shared {
				if r >= len(seen) || seen[r] {
					panic(r)
				}
				seen[r] = true
			}
		} else if r != -1 {
			panic(r)
		}
		// Sample both ends of each lane outside timing.
		if i < lanes || i >= count-lanes {
			for _, item := range basket(i, shared).Items {
				if item.SKU != 0 && stock(c, item.SKU) != want {
					panic(item)
				}
			}
		}
	}
	if (!shared && winners != count) || (shared && (winners != count/2 || stock(c, 0) != 0)) {
		panic(winners)
	}
	sort.Slice(times, func(i, j int) bool { return times[i] < times[j] })
	check(json.NewEncoder(os.Stdout).Encode(map[string]any{"shared": shared, "orders": count, "wins": winners, "seconds": seconds, "rps": float64(count) / seconds, "p50_us": times[(count-1)/2], "p99_us": times[(99*count-1)/100], "max_us": times[count-1]}))
}
func main() {
	if len(os.Args) == 3 && os.Args[2] == "long" {
		count *= 8
	}
	phase(false)
	phase(true)
}
