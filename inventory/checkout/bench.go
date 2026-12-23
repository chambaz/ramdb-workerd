// Native loopback trials. Run from checkouts.py.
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

var count = 131072

const credit = 35000

type line struct {
	SKU   int `json:"sku"`
	Units int `json:"units"`
	Cents int `json:"cents"`
}
type order struct {
	ID       string  `json:"id"`
	Customer int     `json:"customer"`
	Items    [3]line `json:"items"`
}
type paid struct{ Charged, Balance, Earned, Points int }
type result struct {
	Status  string
	Receipt paid
	Error   struct{ Reason string }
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

func basket(i int, shared bool) (order, int) {
	customer := i
	if shared {
		customer = count + i/2
		i += count
	}
	b := order{ID: fmt.Sprintf("order-%06d", i), Customer: customer}
	total, largest := 0, 0
	for j := range b.Items {
		sku := (3*i + j + 1) * 1375913 % (1 << 21)
		price := 100 + sku*48271%10007
		b.Items[j] = line{sku, 1, price}
		total += price
		if price > b.Items[largest].Cents {
			largest = j
		}
	}
	// Each order alone fits. Any two on the same account exceed its credit.
	for shared && total <= credit/2 {
		b.Items[largest].Units++
		total += b.Items[largest].Cents
	}
	if total > credit || b.Items[largest].Units > 16 {
		panic(b)
	}
	return b, total
}

func audit(c *http.Client, b order, spent int, won bool) {
	var s struct {
		Balance, Points int
		Items           []struct{ SKU, Stock int }
	}
	skus := []int{b.Items[0].SKU, b.Items[1].SKU, b.Items[2].SKU}
	post(c, "statement", map[string]any{"customer": b.Customer, "skus": skus}, &s)
	if s.Balance != credit-spent || s.Points != spent/100 || len(s.Items) != 3 {
		panic(s)
	}
	for j, item := range b.Items {
		left := 16
		if won {
			left -= item.Units
		}
		if s.Items[j].SKU != item.SKU || s.Items[j].Stock != left {
			panic(s)
		}
	}
}
func phase(shared bool) {
	var ready, done sync.WaitGroup
	ready.Add(lanes)
	done.Add(lanes)
	gate := make(chan struct{})
	times := make([]int64, count)
	spent := make([]int, count)
	for lane := 0; lane < lanes; lane++ {
		go func(lane int) {
			defer done.Done()
			c := &http.Client{Transport: &http.Transport{}, Timeout: 30 * time.Second}
			defer c.CloseIdleConnections()
			warm, _ := basket(lane, shared)
			audit(c, warm, 0, false)
			ready.Done()
			<-gate
			for i := lane; i < count; i += lanes {
				b, total := basket(i, shared)
				var r result
				times[i] = post(c, "checkout", b, &r)
				switch r.Status {
				case "paid":
					if r.Receipt != (paid{total, credit - total, total / 100, total / 100}) {
						panic(r)
					}
					spent[i] = total
				case "declined":
					if !shared || r.Error.Reason != "insufficient_credit" {
						panic(r)
					}
				default:
					panic(r)
				}
			}
		}(lane)
	}
	ready.Wait()
	start := time.Now()
	close(gate)
	done.Wait()
	seconds := time.Since(start).Seconds()
	wins := 0
	c := &http.Client{Timeout: 30 * time.Second}
	for i, charge := range spent {
		won := charge > 0
		if won {
			wins++
		}
		if shared {
			if won == (spent[i^1] > 0) {
				panic(i)
			}
			charge += spent[i^1]
		}
		if i < lanes || i >= count-lanes {
			b, _ := basket(i, shared)
			audit(c, b, charge, won)
		}
	}
	sort.Slice(times, func(i, j int) bool { return times[i] < times[j] })
	check(json.NewEncoder(os.Stdout).Encode(map[string]any{"shared": shared, "orders": count, "wins": wins, "seconds": seconds, "rps": float64(count) / seconds, "p50_us": times[(count-1)/2], "p99_us": times[(99*count-1)/100], "max_us": times[count-1]}))
}
func main() {
	if len(os.Args) == 3 && os.Args[2] == "long" {
		count *= 2
	}
	phase(false)
	phase(true)
}
