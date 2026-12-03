; A small Lisp program used by the Saqima parser demo.

(define (square x) (* x x))

(define (sum-to n)
  (if (= n 0)
      0
      (+ n (sum-to (- n 1)))))

'(alpha beta (gamma 42) "hello, lisp")

(display (square 9))
(display (sum-to 10))
