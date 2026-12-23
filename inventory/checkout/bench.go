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
	report(times, shared, wins, seconds)
}

func report(times []int64, shared bool, wins int, seconds float64) {
	sort.Slice(times, func(i, j int) bool { return times[i] < times[j] })
	check(json.NewEncoder(os.Stdout).Encode(map[string]any{"shared": shared, "orders": count, "wins": wins, "seconds": seconds, "rps": float64(count) / seconds, "p50_us": times[(count-1)/2], "p99_us": times[(99*count-1)/100], "max_us": times[count-1]}))
}
func main() {
	if len(os.Args) == 3 && os.Args[2] == "long" {
		count *= 2
	}
	if len(os.Args) == 3 && os.Args[2] == "burst" {
		bursts()
	} else {
		phase(false)
		phase(true)
	}
}

// One fresh customer per wave of 32. Six same-price offers have 16
// units each. Two sets of 16 buyers each order three distinct items.
func bursts() {
	waves := count / lanes
	var groups [][6]int
	for i := 0; len(groups) < waves; i++ {
		// The price repeats every 10007 SKUs.
		if 100+i*48271%10007 > 360 {
			continue
		}
		for sku := i; sku+5*10007 < 1<<21 && len(groups) < waves; sku += 6 * 10007 {
			groups = append(groups, [6]int{sku, sku + 10007, sku + 20014, sku + 30021, sku + 40028, sku + 50035})
		}
	}
	times := make([]int64, count)
	steps := make([]int, count)
	// Wait for all clients between waves. Each keeps one HTTP connection.
	barriers := make([]sync.WaitGroup, waves+1)
	for i := range barriers {
		barriers[i].Add(lanes)
	}
	gate := make(chan struct{})
	for lane := 0; lane < lanes; lane++ {
		go func(lane int) {
			c := &http.Client{Transport: &http.Transport{}, Timeout: 30 * time.Second}
			defer c.CloseIdleConnections()
			var warm struct{ Balance int }
			post(c, "statement", map[string]any{"customer": 0, "skus": []int{}}, &warm)
			if warm.Balance != credit {
				panic(warm)
			}
			barriers[0].Done()
			<-gate
			for wave, skus := range groups {
				i := wave*lanes + lane
				b := order{ID: fmt.Sprintf("burst-%06d", i), Customer: wave}
				price := 100 + skus[0]*48271%10007
				for j := range b.Items {
					b.Items[j] = line{skus[3*(lane/16)+j], 1, price}
				}
				var r result
				times[i] = post(c, "checkout", b, &r)
				cost := 3 * price
				step := (credit - r.Receipt.Balance) / cost
				if r.Status != "paid" || step < 1 || step > lanes || r.Receipt != (paid{cost, credit - cost*step, cost / 100, step * (cost / 100)}) {
					panic(r)
				}
				steps[i] = step
				barriers[wave+1].Done()
				barriers[wave+1].Wait()
			}
		}(lane)
	}
	barriers[0].Wait()
	start := time.Now()
	close(gate)
	barriers[waves].Wait()
	seconds := time.Since(start).Seconds()
	c := &http.Client{Timeout: 30 * time.Second}
	for wave, skus := range groups {
		var seen [lanes + 1]bool
		for _, step := range steps[wave*lanes : (wave+1)*lanes] {
			if step == 0 || seen[step] {
				panic(step)
			}
			seen[step] = true
		}
		if wave%128 == 0 || wave == waves-1 {
			var s struct {
				Balance, Points int
				Items           []struct{ SKU, Stock int }
			}
			post(c, "statement", map[string]any{"customer": wave, "skus": skus}, &s)
			cost := 3 * (100 + skus[0]*48271%10007)
			if s.Balance != credit-lanes*cost || s.Points != lanes*(cost/100) || len(s.Items) != 6 {
				panic(s)
			}
			for j, item := range s.Items {
				if item.SKU != skus[j] || item.Stock != 0 {
					panic(s)
				}
			}
		}
	}
	report(times, true, count, seconds)
}
